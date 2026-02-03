FROM rust:1.92-bookworm

# Install system dependencies for anchor-cli (hidapi requires libudev)
RUN apt-get update && apt-get install -y \
    libudev-dev \
    pkg-config \
    && rm -rf /var/lib/apt/lists/*

# Install Solana/Agave CLI
RUN sh -c "$(curl -sSfL https://release.anza.xyz/v3.1.8/install)"

ENV PATH="/root/.local/share/solana/install/active_release/bin:$PATH"

# Install Anchor CLI
RUN cargo install --git https://github.com/coral-xyz/anchor --tag v0.32.1 anchor-cli --locked \
    && /usr/local/cargo/bin/anchor --version

ENV PATH="/usr/local/cargo/bin:$PATH"

WORKDIR /work