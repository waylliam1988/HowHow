fn main() {
    println!("cargo:rerun-if-changed=howhow.rc");
    println!("cargo:rerun-if-changed=../ui/favicon.ico");
    #[cfg(windows)]
    embed_resource::compile("howhow.rc", embed_resource::NONE)
        .manifest_required()
        .expect("could not embed the HowHow Windows icon");
}
