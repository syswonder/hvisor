// Copyright (c) 2025 Syswonder
// hvisor is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//     http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND, EITHER
// EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT, MERCHANTABILITY OR
// FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.
//
// Syswonder Website:
//      https://www.syswonder.org
//
// Authors:
//

//! Rust hvisor CLI and VirtIO MMIO daemon (`hvisor-rs`).

mod daemon;
mod devices;
mod json;
mod sys;
mod zone_cfg;

use std::env;
use std::process::ExitCode;

fn print_usage() {
    eprintln!("Usage:");
    eprintln!("  hvisor-rs zone start <zone.json>");
    eprintln!("  hvisor-rs zone shutdown -id <zone_id> [--force]");
    eprintln!("  hvisor-rs zone list");
    eprintln!("  hvisor-rs virtio start <virtio.json>");
    eprintln!("  hvisor-rs virtio add <virtio.json>");
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        print_usage();
        return ExitCode::FAILURE;
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = args;
        eprintln!("hvisor-rs runtime commands require Linux /dev/hvisor");
        return ExitCode::FAILURE;
    }

    #[cfg(target_os = "linux")]
    {
        let res = match (args[1].as_str(), args[2].as_str()) {
            ("zone", "start") => {
                if args.len() != 4 {
                    Err("usage: hvisor-rs zone start <zone.json>".into())
                } else {
                    zone_cfg::cmd::zone_start(&args[3])
                }
            }
            ("zone", "shutdown") => {
                let mut id: Option<u32> = None;
                let mut force = false;
                let mut i = 3;
                while i < args.len() {
                    match args[i].as_str() {
                        "-id" | "--id" => {
                            i += 1;
                            id = args.get(i).and_then(|s| s.parse::<u32>().ok());
                        }
                        "-f" | "--force" => force = true,
                        other => {
                            return {
                                eprintln!("unknown option: {other}");
                                ExitCode::FAILURE
                            }
                        }
                    }
                    i += 1;
                }
                match id {
                    Some(zid) => zone_cfg::cmd::zone_shutdown(zid, force),
                    None => Err("usage: hvisor-rs zone shutdown -id <zone_id> [--force]".into()),
                }
            }
            ("zone", "list") => zone_cfg::cmd::zone_list(),
            ("virtio", "start") => {
                if args.len() != 4 {
                    Err("usage: hvisor-rs virtio start <virtio.json>".into())
                } else {
                    daemon::virtio_start(&args[3])
                }
            }
            ("virtio", "add") => {
                if args.len() != 4 {
                    Err("usage: hvisor-rs virtio add <virtio.json>".into())
                } else {
                    daemon::control_client("add", &args[3], false)
                }
            }
            _ => {
                print_usage();
                return ExitCode::FAILURE;
            }
        };
        match res {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("error: {msg}");
                ExitCode::FAILURE
            }
        }
    }
}
