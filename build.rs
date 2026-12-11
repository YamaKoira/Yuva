fn main() {
    // The icon, manifest and version details are Windows resources; other
    // platforms skip this. The resource file is written here so the version
    // (Explorer > Properties > Details) always matches Cargo.toml.
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=yuva.ico");
        println!("cargo:rerun-if-changed=yuva.rc");
        println!("cargo:rerun-if-changed=yuva.manifest");

        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let out_dir = std::env::var("OUT_DIR").unwrap();
        let version = env!("CARGO_PKG_VERSION");
        let numbers: Vec<u16> = version
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse().ok())
            .chain(std::iter::repeat(0))
            .take(4)
            .collect();
        let comma = format!("{},{},{},{}", numbers[0], numbers[1], numbers[2], numbers[3]);
        let file = |name: &str| {
            std::path::Path::new(&manifest_dir)
                .join(name)
                .to_string_lossy()
                .replace('\\', "\\\\")
        };

        let rc = format!(
            r#"1 ICON "{icon}"
1 24 "{manifest}"

1 VERSIONINFO
FILEVERSION {comma}
PRODUCTVERSION {comma}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "Yuva image viewer"
            VALUE "FileVersion", "{version}"
            VALUE "ProductName", "Yuva"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#,
            icon = file("yuva.ico"),
            manifest = file("yuva.manifest"),
        );

        let generated = std::path::Path::new(&out_dir).join("yuva-generated.rc");
        std::fs::write(&generated, rc).unwrap();

        embed_resource::compile(&generated, embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
