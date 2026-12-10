# Environment to build the .deb (Debian 12) with tauri-cli.
FROM docker.io/library/rust:1-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
        libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev \
        libxdo-dev libssl-dev build-essential file curl unzip xz-utils \
    && rm -rf /var/lib/apt/lists/*
RUN cargo install tauri-cli --version "^2" --locked
WORKDIR /src
