#!/usr/bin/env bash
# Downloads the data of this test and starts its databases. `./start.sh stop` removes them again.
# One of them is SQL Server: ACCEPT_EULA=Y accepts https://go.microsoft.com/fwlink/?linkid=857698
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

export ACCEPT_EULA="${ACCEPT_EULA:-N}"
if [[ "${1:-}" == stop ]]; then
  docker compose down --volumes
  rm -rf .data
  exit
fi
[[ "$ACCEPT_EULA" == Y ]] || { echo 'SQL Server is free for development. If you accept its licence, https://go.microsoft.com/fwlink/?linkid=857698, start this with ACCEPT_EULA=Y' >&2; exit 1; }

github='https://raw.githubusercontent.com'
ourairports="$github/davidmegginson/ourairports-data/43299cf4f504f743eca25bf0ba21758eea37ff1c"
openflights="$github/jpatokal/openflights/2e38b7b630b1ad1341e36357ede6eb8b8247d544/data"
sum() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
mkdir -p .data
while read -r file url expected; do
  if [[ -f ".data/$file" && "$(sum ".data/$file")" == "$expected" ]]; then continue; fi
  curl -fsSL --retry 3 -o ".data/$file.part" "$url"
  [[ "$(sum ".data/$file.part")" == "$expected" ]] || { echo "$file is not the file this test was made for: $url" >&2; exit 1; }
  mv ".data/$file.part" ".data/$file"
done <<FILES
airports.csv $ourairports/airports.csv 7826a6680bbd1b8a5199cf62df5fd5d6a7c3debac5d10cb7ee7c49d7d19cd73d
countries.csv $ourairports/countries.csv 2a9dbee691125b0cdb8ceb5fe227c48c903f99c488963b8e53e2ab366521c639
runways.csv $ourairports/runways.csv 95fd8290f8ab0170ab63940bdb17a4a6c8dbffe12e9cf381a583cccc1541de68
airlines.dat $openflights/airlines.dat 39be1a432e8b04ebc12860c29281c974a9cb52169c82b2456a835d66ab1548a1
airports.dat $openflights/airports.dat 9387cdb38df5bd664da823f8ccb69fdd9b33a1888f5b7cca09c34a3cd9ff59f9
planes.dat $openflights/planes.dat 04ba419335a6ff1fd0e0383d0454ff5162b9e39fc76c0a02271b5fc57483d3ce
routes.dat $openflights/routes.dat bd373706238134f619c624c606dccc74c05c2582a977c489c81de501735f2390
strikes.csv $github/rfordatascience/tidytuesday/8383fa7db0259757228a67dbe7847a4df3fc64ad/data/2019/2019-07-23/wildlife_impacts.csv a273100bd59666c2a2c64e921ddc44dd8b413ce3977f831cbfaed6251c19870c
airline-safety.csv $github/fivethirtyeight/data/4c1ff5e3aef1816ae04af63218015066e186c147/airline-safety/airline-safety.csv 064300a3542fe4c3ee61aac54f55e95208a862eb11182c6ab48cc2618cbd58b3
FILES

docker compose down --volumes
docker compose up --detach --wait
docker compose exec -T sqlserver /opt/mssql-tools18/bin/sqlcmd -C -S 127.0.0.1 -U sa -P Demo-admin-1 -b -i /safety.sql
