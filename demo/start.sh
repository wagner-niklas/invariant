#!/usr/bin/env bash
# Starts the demo. It needs Docker and nothing else: it downloads the data, starts the databases,
# and builds and starts Invariant. Run it again at any time; your work in the app stays.
#
#   ./demo/start.sh             everything, with the app on http://localhost:8090
#   ./demo/start.sh databases   only the databases, for an app that you start yourself
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

export INVARIANT_DEMO_PORT="${INVARIANT_DEMO_PORT:-8090}"
only="${1:-}"
fail() { printf '\n%s\n' "$*" >&2; exit 1; }
[[ -z "$only" || "$only" == databases ]] || fail "There is no \"$only\". Use ./demo/start.sh or ./demo/start.sh databases"
command -v curl >/dev/null || fail 'The demo needs curl to download the data.'
command -v docker >/dev/null || fail 'The demo needs Docker: https://docs.docker.com/get-started/get-docker/'
docker info >/dev/null 2>&1 || fail 'Docker is not running. Start it and try again.'

sum() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

# One version of each file, so that everybody gets the same answers. The checksum says that it is this one.
download() {
  local file=".data/$1" url="$2" expected="$3"
  if [[ -f "$file" && "$(sum "$file")" == "$expected" ]]; then return; fi
  curl -fsSL --retry 3 --max-time 300 -o "$file.part" "$url" || { echo "$1 could not be downloaded from $url" >&2; return 1; }
  [[ "$(sum "$file.part")" == "$expected" ]] || { echo "$1 is not the file this demo was made for: $url" >&2; return 1; }
  # Under its name only once it is complete.
  mv "$file.part" "$file"
}

echo '1. Downloading the data (28 MB, only the first time) …'
mkdir -p .data
sun='https://oedi-data-lake.s3.amazonaws.com/tracking-the-sun/2024/state%3D'
part='975d0624-ef42-4442-a6b6-46e6cbd8f20b.c000.snappy.parquet'
sam='https://raw.githubusercontent.com/NatLabRockies/SAM/784177b634fa1475fda6672b70595e087a238aea/deploy/libraries'
jobs=()
download sales-AZ.parquet "${sun}AZ/part-00000-$part" 5e46787356f1c56c8a11e506da8daf33c11ae07d1f250391ee531840d330a9b7 & jobs+=($!)
download sales-CO.parquet "${sun}CO/part-00006-$part" 57fdad62ae79ba51bdf83d8e6741a97fe4fa13b59e5f9146d40be8091012a471 & jobs+=($!)
download sales-MA.parquet "${sun}MA/part-00005-$part" e2e40b2f3c083036c48a9ad61a2f81c455fe02da7e9e261dee703687e98527ec & jobs+=($!)
download sales-NY.parquet "${sun}NY/part-00004-$part" 4e6053eb620d37c7d102308ea5389db73a0cda83ac7f4e97c2b7dc755aa6ab1e & jobs+=($!)
download modules.csv "$sam/CEC%20Modules.csv" a28cf8956a839ed98bb941809b439e4907f5b4c237bd9299bc123fb502c29aff & jobs+=($!)
download inverters.csv "$sam/CEC%20Inverters.csv" 0c1b2188415dad6928f91f1a4c9a820dadc80962549f903d57d9282ba3753760 & jobs+=($!)
download sunspec.tar.gz https://codeload.github.com/sunspec/models/tar.gz/90b4a331dcca1d6eac69c1bead952fddcc5852e0 8c46d7cb58de37a726d639206ce8b7be5e600cb50d97c8e57e438331933aa4a5 & jobs+=($!)
# Reads the Parquet files (MIT licence).
download hyparquet.tgz https://registry.npmjs.org/hyparquet/-/hyparquet-1.35.3.tgz 4c214b59199c379092f820556d0faf477d01e3a60c3c38beef71963321333544 & jobs+=($!)
ok=1
for job in "${jobs[@]}"; do wait "$job" || ok=0; done
[[ $ok == 1 ]] || fail 'Not all of the data is there. Try again.'

echo '2. Making the tables …'
mkdir -p .data/hyparquet
tar -xzf .data/hyparquet.tgz -C .data/hyparquet --strip-components 1
# Everything that can be downloaded again is in .data; registers.csv is for you to upload.
docker run --rm --user "$(id -u):$(id -g)" --volume "$PWD:/demo" --workdir /demo oven/bun:1.5.0 bun prepare.mjs || fail 'The tables could not be made.'

# Compiling needs most of the memory that Docker has, so nothing else of the demo runs meanwhile. And
# the databases start anew each time: the data is as it was, also after a start that was interrupted.
docker compose rm --stop --force --volumes sales engineering 2>/dev/null
docker compose down 2>/dev/null
if [[ "$only" != databases ]]; then
  echo '3. Building Invariant (several minutes the first time) …'
  docker compose build invariant || fail 'Invariant could not be built. If Docker says "killed" or "signal: 9", give it more memory: 8 GB are enough.'
fi

echo '4. Starting the databases (about 400 MB to download the first time) …'
docker compose up --detach --wait sales engineering || fail "Docker could not start the databases. Are the ports 5434, 3308 and $INVARIANT_DEMO_PORT free? Another one for the app: INVARIANT_DEMO_PORT=8099 ./demo/start.sh"

if [[ "$only" == databases ]]; then
  printf '\nThe databases run. What to connect: demo/README.md\n'
  exit
fi

echo '5. Starting Invariant …'
docker compose up --detach --wait || fail 'Docker could not start Invariant.'
app="http://localhost:$INVARIANT_DEMO_PORT"
for _ in $(seq 60); do
  if curl -fs -o /dev/null "$app"; then
    # Until there is an account, every start prints a new link that creates it.
    link="$(docker compose logs --no-log-prefix invariant | grep 'Create the administrator account' | tail -n 1 | grep -o 'http[^[:space:]]*' || true)"
    if [[ "$(curl -fs "$app/api/auth" || true)" == *'"accounts":true'* ]]; then link=''; fi
    if [[ -n "$link" ]]; then
      printf '\nThe demo is ready.\n\n  Open %s\n  Then follow demo/README.md from step 2.\n\n' "$link"
    else
      printf '\nThe demo is ready, with your work from before.\n\n  Open %s\n\n' "$app"
    fi
    exit
  fi
  sleep 1
done
docker compose logs --tail 20 invariant
fail 'Invariant does not answer. Its last messages are above.'
