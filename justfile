set dotenv-load

# Show all commands
default:
    @just --list

# Install frontend packages
setup:
    cd apps/web && bun install

# The server has the built web app inside, so it does not compile without one.
[private]
ui:
    test -f apps/web/dist/index.html || (cd apps/web && bun install && bun run build)

# Start backend and frontend, with a test user for every role in data-dev/
[parallel]
dev: dev-server web

[private]
dev-server: ui
    INVARIANT_DATA=data-dev INVARIANT_DEV_USERS=1 INVARIANT_PUBLIC_URL=http://localhost:3000 cargo run -p server

# Start `just dev` fresh the next time. Your data/ folder stays
reset:
    rm -rf data-dev

# Start the server
server: ui
    cargo run -p server

# Start the web app with reload on save
web:
    cd apps/web && bun run dev

# Run all tests
test: ui
    cargo test --workspace
    cd apps/web && bun run test

# Check formatting and lints
check: ui
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cd apps/web && bun run lint

# Build the frontend, then the release binary
build:
    cd apps/web && bun install --frozen-lockfile && bun run build
    cargo build --release -p server

# Build the Docker image
docker:
    docker build -t invariant .

# Show what takes up space
size:
    du -sh target apps/web/node_modules
