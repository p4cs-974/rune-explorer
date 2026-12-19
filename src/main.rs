mod actions;
mod app;
mod batch;
mod bench;
mod blood_switch;
mod blood_tools;
mod dialog;
mod file_ops;
mod file_types;
mod file_viewer;
mod format;
mod fs_reader;
mod history;
mod listing;
mod ops;
mod palette;
mod pane;
mod path_bar;
mod preview;
mod search;
mod search_bar;
mod settings;
mod settings_page;
mod shortcuts;
mod tabs;
mod view;
mod windows;

fn main() {
    // Without Rune's tooling, `--snap`/`--tree`/`--script` are ignored and the app would open a
    // real window instead of rendering headless. Refuse rather than surprise.
    if !cfg!(feature = "bench") && std::env::args().skip(1).any(|a| a.starts_with("--")) {
        eprintln!("rune-explorer: tooling flags need a build with `--features bench`");
        std::process::exit(2);
    }
    bench::install(app::app()).run();
}
