fn main() {
    // The names of elements are what the tests search for.
    let config = slint_build::CompilerConfiguration::new().with_debug_info(true);
    slint_build::compile_with_config("../runtime/ui/gallery.slint", config)
        .expect("compile the component gallery");
}
