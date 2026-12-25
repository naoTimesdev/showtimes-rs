fn main() {
    // `sqlx::migrate!` embeds the files, but cargo does not notice new ones by itself
    println!("cargo:rerun-if-changed=migrations");
}
