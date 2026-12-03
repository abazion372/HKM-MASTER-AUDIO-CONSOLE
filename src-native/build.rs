fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    #[cfg(target_os = "windows")]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("icons/icon.ico");
        res.set("ProductName", "HKM Audio System");
        res.set("FileDescription", "HKM Audio System v2.0 — Pure Native 64-Bit Audio Console");
        res.set("CompanyName", "HKM Audio Systems");
        res.set("LegalCopyright", "Copyright (c) HKM Audio Systems");
        let _ = res.compile();
    }
}
