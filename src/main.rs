#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod app;
mod backup;
mod hotkeys;
mod i18n;
mod platform;
mod settings;
mod ui;

fn main() {
    i18n::configure("auto");
    let cli = match backup::parse_cli_args(std::env::args().skip(1)) {
        Ok(cli) => cli,
        Err(error) => {
            backup::attach_parent_console();
            eprintln!("{error}");
            platform::log(&error);
            std::process::exit(1);
        }
    };
    if let Some(cmd) = cli {
        if let Err(error) = backup::run_cli(cmd) {
            eprintln!("{error}");
            platform::log(&error);
            std::process::exit(1);
        }
        return;
    }
    let result = if std::env::args().any(|a| a == "--settings-ui") {
        ui::settings::run()
    } else {
        app::run()
    };
    if let Err(error) = result {
        platform::report(&error);
        std::process::exit(1);
    }
}
