fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=../../res/zireael.ico");
        let _ = embed_resource::compile("zireael.rc", embed_resource::NONE);
    }
}
