use std::process::ExitCode;

// TODO(https://github.com/inflexa-ai/inflexa-packages/issues/4): implement solve,
// materialize, load-check, elf-audit, and sbom subcommands on rattler.
fn main() -> ExitCode {
    eprintln!("inflexa-pkg is not implemented yet (tracked in inflexa-ai/inflexa-packages#4)");
    ExitCode::FAILURE
}
