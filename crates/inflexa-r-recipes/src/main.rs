use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    match inflexa_r_recipes::run_args(std::env::args_os()).await {
        Ok(Some(output)) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            err.exit_code()
        }
    }
}
