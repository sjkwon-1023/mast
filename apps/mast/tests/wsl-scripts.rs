#[path = "../src-tauri/src/provision/script.rs"]
mod script;

#[path = "../src-tauri/src/host/release.rs"]
mod release;

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("release") => {
            let tabs = args.map(|id| id.parse::<u64>().unwrap());
            print!("{}", release::release_script(tabs));
        }
        Some("setup") => {
            println!("{}", script::SETUP_VERSION);
            print!("{}", script::setup_script());
        }
        _ => panic!("expected setup or release"),
    }
}
