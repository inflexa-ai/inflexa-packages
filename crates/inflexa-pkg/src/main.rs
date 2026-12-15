use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let output = inflexa_pkg::run_args(std::env::args_os()).await;
    print!("{}", output.stdout);
    eprint!("{}", output.stderr);
    ExitCode::from(output.code)
}
