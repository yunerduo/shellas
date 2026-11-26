// The SecureNetTerm-shaped bastion bridge: a bastion host launches this the
// way it launches SecureNetTerm, and `shellrs::bridge` turns its arguments
// into a link for ShellAs. See `src/bridge/mod.rs`.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    std::process::exit(shellrs::bridge::main());
}
