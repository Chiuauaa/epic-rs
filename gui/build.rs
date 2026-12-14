fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .with_bundled_translations("lang")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("a interface não compilou");

    println!("cargo::rerun-if-changed=data/epic-rs.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|system| system == "windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("data/epic-rs.ico")
            .set("ProductName", "epic-rs")
            .set("FileDescription", "epic-rs");
        resource.compile().expect("não consegui embutir o ícone");
    }
}
