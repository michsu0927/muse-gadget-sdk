// Copyright (c) Meta Platforms, Inc. and affiliates.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Windows BLE peripheral helper for the Muse Gadget setup service.
//!
//! The Linux SDK advertises the setup service through BlueZ
//! (`linux/src/musegadget/ble_server.py`). Windows has no BlueZ, so this
//! helper owns only the BLE peripheral layer through WinRT
//! `GattServiceProvider` and talks to the (portable) Python core over
//! stdin/stdout JSON lines:
//!
//! Events written to stdout, one JSON object per line:
//!   {"type":"advertisement","status":"started"|"aborted"|...}
//!   {"type":"subscribed","clients":<n>}   TX subscriber count changed
//!   {"type":"rx","data":"<base64>"}       phone wrote to the RX characteristic
//!   {"type":"error","message":"..."}
//!
//! Commands read from stdin, one JSON object per line:
//!   {"type":"tx","data":"<base64>"}       notify TX subscribers with these bytes
//!
//! Human-readable logging goes to stderr. Closing stdin stops advertising
//! and exits.
//!
//! Known Windows limitation: WinRT cannot set a custom advertised
//! LocalName; the advertisement carries the computer name. The Muse app's
//! discovery appears to filter on the advertised name, so for pairing the
//! computer may need to be renamed (e.g. `MG-WIN`) and rebooted first;
//! after pairing the original name can be restored. See ../README.md.

use std::io::{BufRead, Write};
use std::sync::Mutex;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};

/// Serialize stdout so event lines from WinRT callbacks never interleave.
static STDOUT_LOCK: Mutex<()> = Mutex::new(());

fn emit(line: String) {
    let _guard = STDOUT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    let _ = writeln!(handle, "{line}");
    let _ = handle.flush();
}

fn emit_error(message: &str) {
    eprintln!("[ble-helper] error: {message}");
    emit(format!(
        "{{\"type\":\"error\",\"message\":{}}}",
        json_string(message)
    ));
}

/// Minimal JSON string escaping; enough for our own event messages.
fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Extract the string value of `"data"` from one JSON command line.
/// The protocol is ours and the payload is base64, so a full JSON parser
/// is unnecessary; anything malformed returns None.
fn extract_data_field(line: &str) -> Option<String> {
    let key = line.find("\"data\"")?;
    let rest = &line[key + 6..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("[ble-helper] this helper only runs on Windows (WinRT BLE peripheral).");
    eprintln!("[ble-helper] Cross-compile it with the Dockerfile in windows/.");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    if let Err(e) = run() {
        emit_error(&format!("fatal: {e}"));
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn run() -> windows::core::Result<()> {
    use windows::Devices::Bluetooth::GenericAttributeProfile::{
        GattCharacteristicProperties, GattLocalCharacteristic, GattLocalCharacteristicParameters,
        GattProtectionLevel, GattServiceProvider, GattServiceProviderAdvertisementStatus,
        GattServiceProviderAdvertisingParameters, GattWriteOption,
    };
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
    use windows::core::{GUID, InRef};

    // Same UUIDs as linux/src/musegadget/ble_server.py.
    const SERVICE_UUID: GUID = GUID {
        data1: 0x7fdd3d1c,
        data2: 0x38ea,
        data3: 0x46cf,
        data4: [0x8b, 0x46, 0x31, 0x4e, 0xcf, 0x5f, 0x24, 0x0c],
    };
    const RX_UUID: GUID = GUID {
        data1: 0x4d593029,
        data2: 0x28a2,
        data3: 0x4a6e,
        data4: [0xa1, 0xf0, 0x3c, 0x2d, 0x5e, 0x8f, 0x9b, 0x01],
    };
    const TX_UUID: GUID = GUID {
        data1: 0xd75dc4ca,
        data2: 0x7b2b,
        data3: 0x4e9c,
        data4: [0x8f, 0x0a, 0x1d, 0x2e, 0x3f, 0x4a, 0x5b, 0x6c],
    };

    fn buffer_from_bytes(data: &[u8]) -> windows::core::Result<IBuffer> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(data)?;
        writer.DetachBuffer()
    }

    fn bytes_from_buffer(buffer: &IBuffer) -> windows::core::Result<Vec<u8>> {
        let reader = DataReader::FromBuffer(buffer)?;
        let len = reader.UnconsumedBufferLength()? as usize;
        let mut bytes = vec![0u8; len];
        reader.ReadBytes(&mut bytes)?;
        Ok(bytes)
    }

    fn make_characteristic(
        service: &windows::Devices::Bluetooth::GenericAttributeProfile::GattLocalService,
        uuid: GUID,
        properties: GattCharacteristicProperties,
    ) -> windows::core::Result<GattLocalCharacteristic> {
        let parameters = GattLocalCharacteristicParameters::new()?;
        parameters.SetCharacteristicProperties(properties)?;
        parameters.SetReadProtectionLevel(GattProtectionLevel::Plain)?;
        parameters.SetWriteProtectionLevel(GattProtectionLevel::Plain)?;
        let result = service.CreateCharacteristicAsync(uuid, &parameters)?.join()?;
        result.Characteristic()
    }

    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };

    let provider_result = GattServiceProvider::CreateAsync(SERVICE_UUID)?.join()?;
    let provider = provider_result.ServiceProvider().map_err(|e| {
        eprintln!(
            "[ble-helper] CreateAsync failed, BluetoothError={:?}",
            provider_result.Error()
        );
        e
    })?;
    let service = provider.Service()?;

    let rx = make_characteristic(
        &service,
        RX_UUID,
        GattCharacteristicProperties::Write | GattCharacteristicProperties::WriteWithoutResponse,
    )?;
    let tx = make_characteristic(
        &service,
        TX_UUID,
        GattCharacteristicProperties::Read | GattCharacteristicProperties::Notify,
    )?;

    // Phone -> device: forward every RX write to the Python core.
    rx.WriteRequested(&TypedEventHandler::new(
        move |_sender,
              args: InRef<
            windows::Devices::Bluetooth::GenericAttributeProfile::GattWriteRequestedEventArgs,
        >| {
            let Some(args) = args.as_ref() else { return Ok(()) };
            match args.GetRequestAsync().and_then(|op| op.join()) {
                Ok(request) => {
                    match request.Value().and_then(|v| bytes_from_buffer(&v)) {
                        Ok(bytes) => {
                            eprintln!("[ble-helper] rx {} bytes", bytes.len());
                            emit(format!(
                                "{{\"type\":\"rx\",\"data\":\"{}\"}}",
                                BASE64.encode(&bytes)
                            ));
                        }
                        Err(e) => emit_error(&format!("rx read failed: {e}")),
                    }
                    if request.Option() == Ok(GattWriteOption::WriteWithResponse) {
                        let _ = request.Respond();
                    }
                }
                Err(e) => emit_error(&format!("rx GetRequestAsync failed: {e}")),
            }
            Ok(())
        },
    ))?;

    // TX reads get an empty value; real payloads go out as notifications.
    tx.ReadRequested(&TypedEventHandler::new(
        move |_sender,
              args: InRef<
            windows::Devices::Bluetooth::GenericAttributeProfile::GattReadRequestedEventArgs,
        >| {
            let Some(args) = args.as_ref() else { return Ok(()) };
            if let Ok(request) = args.GetRequestAsync().and_then(|op| op.join()) {
                if let Ok(buffer) = buffer_from_bytes(&[]) {
                    let _ = request.RespondWithValue(&buffer);
                }
            }
            Ok(())
        },
    ))?;

    tx.SubscribedClientsChanged(&TypedEventHandler::new(
        move |sender: InRef<GattLocalCharacteristic>, _args| {
            let clients = sender
                .as_ref()
                .and_then(|c| c.SubscribedClients().ok())
                .and_then(|list| list.Size().ok())
                .unwrap_or(0);
            eprintln!("[ble-helper] tx subscribers: {clients}");
            emit(format!("{{\"type\":\"subscribed\",\"clients\":{clients}}}"));
            Ok(())
        },
    ))?;

    provider.AdvertisementStatusChanged(&TypedEventHandler::new(
        move |_sender,
              args: InRef<
            windows::Devices::Bluetooth::GenericAttributeProfile::GattServiceProviderAdvertisementStatusChangedEventArgs,
        >| {
            let status = args
                .as_ref()
                .and_then(|a| a.Status().ok())
                .unwrap_or(GattServiceProviderAdvertisementStatus::Stopped);
            let name = match status {
                GattServiceProviderAdvertisementStatus::Created => "created",
                GattServiceProviderAdvertisementStatus::Started => "started",
                GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData => {
                    "started-without-all-advertisement-data"
                }
                GattServiceProviderAdvertisementStatus::Aborted => "aborted",
                _ => "stopped",
            };
            eprintln!("[ble-helper] advertisement status: {name}");
            emit(format!(
                "{{\"type\":\"advertisement\",\"status\":\"{name}\"}}"
            ));
            Ok(())
        },
    ))?;

    let adv_parameters = GattServiceProviderAdvertisingParameters::new()?;
    adv_parameters.SetIsConnectable(true)?;
    adv_parameters.SetIsDiscoverable(true)?;
    provider.StartAdvertisingWithParameters(&adv_parameters)?;
    eprintln!("[ble-helper] advertising setup service; waiting for stdin commands");

    // Device -> phone: stdin JSON lines become TX notifications.
    // EOF (Python core exited) stops advertising and exits.
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                emit_error(&format!("stdin read failed: {e}"));
                break;
            }
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !line.contains("\"tx\"") {
            emit_error(&format!("unknown command: {line}"));
            continue;
        }
        let Some(data) = extract_data_field(line) else {
            emit_error("tx command without data field");
            continue;
        };
        let bytes = match BASE64.decode(data.as_bytes()) {
            Ok(bytes) => bytes,
            Err(e) => {
                emit_error(&format!("tx base64 decode failed: {e}"));
                continue;
            }
        };
        match buffer_from_bytes(&bytes)
            .and_then(|buffer| tx.NotifyValueAsync(&buffer))
            .and_then(|op| op.join())
        {
            Ok(status) => eprintln!("[ble-helper] tx {} bytes -> {status:?}", bytes.len()),
            Err(e) => emit_error(&format!("tx notify failed: {e}")),
        }
    }

    eprintln!("[ble-helper] stdin closed, stopping advertising");
    let _ = provider.StopAdvertising();
    Ok(())
}
