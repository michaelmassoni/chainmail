fn main() {
    glib_build_tools::compile_resources(
        &["data/symbolic"],
        "data/symbolic/icons.gresource.xml",
        "icons.gresource",
    );
}
