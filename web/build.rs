fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|system| system == "windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("../gui/data/epic-rs.ico")
            .set("ProductName", "epic-rs")
            .set("FileDescription", "Página da Epic");
        resource.compile().expect("não consegui embutir o ícone");
    }
}
