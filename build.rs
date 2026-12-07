fn main() {
    // Common Controls v6 is required for TaskDialogIndirect (and modern controls).
    // The manifest must be embedded in the final executable, not in a dependency.
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.ico");
    println!("cargo:rerun-if-changed=app.manifest");
    embed_resource::compile("app.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
