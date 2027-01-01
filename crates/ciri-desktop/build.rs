fn main() {
    println!("cargo:rerun-if-changed=zireael.rc");
    println!("cargo:rerun-if-changed=../../res/zireael.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let _ = embed_resource::compile("zireael.rc", embed_resource::NONE);
    }
}
