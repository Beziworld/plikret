//! Adds the icon and the description of the program to the Windows executable.

fn main() {
    println!("cargo:rerun-if-changed=assets/plikret.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("assets/plikret.ico");
    resource.set("ProductName", "Plikret").set("FileDescription", "Plikret").set("LegalCopyright", "MIT");
    if let Err(e) = resource.compile() {
        println!("cargo:warning=The executable has no icon: {e}");
    }
}
