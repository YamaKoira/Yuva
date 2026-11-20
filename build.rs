fn main() {
    println!("cargo:rerun-if-changed=yuva.ico");
    println!("cargo:rerun-if-changed=yuva.rc");
    println!("cargo:rerun-if-changed=yuva.manifest");

    embed_resource::compile("yuva.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
