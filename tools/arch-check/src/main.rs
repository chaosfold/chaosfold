fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match chaosfold_arch_check::run_cli_args(&args) {
        Ok(out) => println!("{out}"),
        Err(err) => {
            eprintln!("ERROR: {err}");
            std::process::exit(2);
        }
    }
}
