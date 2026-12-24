# Multi-stage Rust + Frontend build for ESA API & Command Center

FROM oven/bun:1-alpine AS frontend-builder

WORKDIR /app/frontend
COPY frontend/package.json frontend/bun.lock* ./
RUN bun install --frozen-lockfile || bun install
COPY frontend/ ./
RUN bun run build

FROM rust:1-bookworm AS builder

WORKDIR /app

# Install dependencies
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    && rm -rf /var/lib/apt/lists/*

# Copy workspace files
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

# Build release binary
RUN cargo build --release --bin esa-api

# Runtime stage
FROM debian:bookworm-slim

WORKDIR /app

# Install runtime dependencies
RUN apt-get update && apt-get install -y \
    ca-certificates \
    curl \
    libssl3 \
    && rm -rf /var/lib/apt/lists/*

# Copy binary and built frontend dashboard
COPY --from=builder /app/target/release/esa-api /app/esa-api
COPY --from=frontend-builder /app/frontend/dist /app/frontend/dist

# Expose port
EXPOSE 8080

# Configure default sandbox simulation mode for demo clusters (no Postgres/Ollama/k8s required)
ENV ESA_ENABLE_SIMULATED_CHECKOUT=true
ENV ESA_PAYMENT_MODE=sandbox
ENV RAZORPAY_MODE=test
ENV KUBERNETES_ENABLED=false
ENV PORT=8080

# Run the binary
CMD ["/app/esa-api"]
