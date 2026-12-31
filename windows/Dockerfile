# Cross-compile the Windows BLE helper to a single .exe from Linux/macOS.
#
#   docker build -t musegadget-ble-helper windows/
#   docker create --name ble-helper-extract musegadget-ble-helper
#   docker cp ble-helper-extract:/musegadget-ble-helper.exe .
#   docker rm ble-helper-extract
#
# The final image contains only the .exe (scratch); it is a build artifact
# carrier, not something you run in Docker. The exe runs natively on
# Windows 10/11 and uses the built-in Bluetooth stack via WinRT.

FROM rust:1-bookworm AS build

RUN apt-get update \
    && apt-get install -y --no-install-recommends gcc-mingw-w64-x86-64 \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add x86_64-pc-windows-gnu

WORKDIR /build
COPY ble-helper/Cargo.toml ble-helper/Cargo.toml
COPY ble-helper/src ble-helper/src

# Statically link the mingw runtime so the exe needs no DLLs beside it.
ENV RUSTFLAGS="-C target-feature=+crt-static"
RUN cd ble-helper \
    && cargo build --release --target x86_64-pc-windows-gnu \
    && cp target/x86_64-pc-windows-gnu/release/musegadget-ble-helper.exe /musegadget-ble-helper.exe

FROM scratch
COPY --from=build /musegadget-ble-helper.exe /musegadget-ble-helper.exe
