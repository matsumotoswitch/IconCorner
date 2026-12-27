fn main() {
    println!("cargo:rerun-if-changed=assets/iconcorner.ico");
    println!("cargo:rerun-if-changed=assets/iconcorner.manifest");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("assets/iconcorner.ico", "1");
        res.set_manifest_file("assets/iconcorner.manifest");
        res.set("ProductName", "IconCorner");
        res.set("FileDescription", "IconCorner");
        res.compile().expect("Failed to compile Windows resources");
    }
}
