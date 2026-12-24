fn main() -> Result<(), std::env::VarError> {
    let package = std::env::var("CARGO_MANIFEST_DIR")?;
    println!("cargo::rustc-env=PACKAGE_IN_THIS_CHECKOUT={package}");
    Ok(())
}
