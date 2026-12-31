# Windows BLE helper (prototype)

The Linux SDK (`linux/`) turns a Linux computer into a Muse Gadget. Its
only Linux-specific layer is the BLE peripheral used for pairing:
`linux/src/musegadget/ble_server.py` advertises the setup service through
BlueZ. Everything else — pairing protocol, Noise session, command
execution — is portable Python.

This directory is a prototype of the Windows equivalent of that one layer:
a small Rust program that publishes the same GATT service through the
Windows WinRT Bluetooth APIs (`GattServiceProvider`) and talks to the
Python core over stdin/stdout JSON lines. The end goal is a single
`musegadget.exe` (Python core + this helper) that runs natively on
Windows — no VM, no Bluetooth passthrough, no dual-boot.

```
phone (Muse app) --BLE--> musegadget-ble-helper.exe --JSON lines--> Python core
                              (WinRT GATT server)      stdin/stdout   (pairing, Noise,
                                                                       commands)
```

## GATT layout (identical to Linux)

| Item | UUID | Properties |
| --- | --- | --- |
| Setup service | `7fdd3d1c-38ea-46cf-8b46-314ecf5f240c` | primary, advertised |
| RX (phone writes) | `4d593029-28a2-4a6e-a1f0-3c2d5e8f9b01` | write, write-without-response |
| TX (device replies) | `d75dc4ca-7b2b-4e9c-8f0a-1d2e3f4a5b6c` | read, notify |

## Protocol

Events on stdout, one JSON object per line:

```json
{"type":"advertisement","status":"started"}
{"type":"subscribed","clients":1}
{"type":"rx","data":"<base64 of the bytes the phone wrote to RX>"}
{"type":"error","message":"..."}
```

Commands on stdin, one JSON object per line:

```json
{"type":"tx","data":"<base64 of bytes to notify on TX>"}
```

Logging goes to stderr. Closing stdin stops advertising and exits, so the
Python core can supervise the helper as a child process.

## Build the .exe (Docker, from Linux/macOS/Windows)

```sh
docker build -t musegadget-ble-helper windows/
docker create --name ble-helper-extract musegadget-ble-helper
docker cp ble-helper-extract:/musegadget-ble-helper.exe .
docker rm ble-helper-extract
```

The image's final stage is `scratch` containing only the exe; it is an
artifact carrier, not a runnable container. The exe statically links the
mingw runtime, so it needs no DLLs beside it.

Without Docker, on any machine with Rust + mingw-w64:

```sh
rustup target add x86_64-pc-windows-gnu
cd windows/ble-helper
RUSTFLAGS="-C target-feature=+crt-static" \
  cargo build --release --target x86_64-pc-windows-gnu
# -> target/x86_64-pc-windows-gnu/release/musegadget-ble-helper.exe
```

Or natively on Windows with the MSVC toolchain: `cargo build --release`.

## Try it on Windows

1. Copy `musegadget-ble-helper.exe` to the Windows PC. Make sure Bluetooth
   is on. No admin rights needed.
2. Run it from a terminal: `.\musegadget-ble-helper.exe`
   You should see `advertisement status: started` on stderr and a
   `{"type":"advertisement","status":"started"}` line on stdout.
3. On the phone, open nRF Connect and scan. The PC appears under its
   computer name; connect and check that the setup service
   `7fdd3d1c-…` with RX/TX characteristics is listed. Subscribe to TX,
   write bytes to RX — they show up as `{"type":"rx",...}` lines. Type a
   `{"type":"tx","data":"aGk="}` line into the terminal and nRF Connect
   receives the notification `hi`.
4. Ctrl+C / close the terminal to stop.

## Known limitations

- **Advertised name is the computer name.** WinRT cannot set a custom
  BLE LocalName. The Muse app's device discovery appears to filter on
  the advertised name (a gadget advertises as `MuseGadgetXXXXXX`), so
  the app may not list the PC even though the service UUID is correct
  and nRF Connect sees it. Field reports (see issue #387) show that
  temporarily renaming the computer to e.g. `MG-WIN` and rebooting makes
  the app discover it for pairing; after pairing, the original name can
  be restored and the gadget keeps working over the network. Renaming a
  PC can affect network shares and services, so treat this as a pairing
  workaround, not a requirement we want to ship.
- **No manufacturer data.** Linux/ESP32 gadgets advertise manufacturer
  data (company `0xFFFF`, value `[0]` = unpaired) as a paired flag.
  `GattServiceProvider` advertising does not let us add it; a parallel
  `BluetoothLEAdvertisementPublisher` broadcast is possible but
  non-connectable and may go out under a different address. Not
  implemented in this prototype.
- **One 128-bit service slot.** A connectable legacy advertisement is
  31 bytes; if another app (e.g. a vendor companion service) already
  registered a custom 128-bit GATT service, our advertisement can end
  in status `aborted`. Stop the other app and retry.
- **Prototype scope.** This helper only proves the BLE layer. Wiring it
  into the Python core (replacing `ble_server.py`), Windows paths
  (`%ProgramData%\musegadget`), a Windows service / scheduled task, and
  PowerShell instead of `/bin/bash` for `system.run` are follow-up work.
