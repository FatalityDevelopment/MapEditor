fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The UI runs on the main thread, which Windows gives 1 MiB of stack: a debug build's deep layouts overflow it.
    // 8 MiB, as other GPUI apps use.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
    println!("cargo:rerun-if-changed=assets/mapeditor.ico");
    embed_resource::compile("assets/mapeditor.rc", embed_resource::NONE).manifest_optional()?;
    Ok(())
}
