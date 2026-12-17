fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-light".into());
    slint_build::compile_with_config("ui/app.slint", config)
        .expect("编译 Slint UI 失败");
}
