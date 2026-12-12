fn main() {
    slint_build::compile("ui/app.slint").expect("Slint build failed");

    // Windows: give the .exe its icon and file details (Explorer, taskbar, installer).
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../data/icons/smart-clock.ico")
            .set("ProductName", "Smart Clock")
            .set("FileDescription", "Smart Clock");
        res.compile().expect("embedding Windows resources failed");
    }
}
