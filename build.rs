fn main() {
    println!("cargo:rerun-if-changed=assets/glasshud.ico");
    println!("cargo:rerun-if-env-changed=GLASSHUD_UIACCESS");
    let top = std::env::var("GLASSHUD_UIACCESS").is_ok_and(|v| v == "1");
    let ui_access = if top { "true" } else { "false" };
    let trust = format!(
        r#"<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="{ui_access}"/></requestedPrivileges></security></trustInfo>"#
    );
    let manifest = format!(
        r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">{trust}<dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency><compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/></application></compatibility></assembly>"#
    );
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/glasshud.ico");
    res.set_manifest(&manifest);
    res.set("FileDescription", "GlassHUD");
    res.set("ProductName", "GlassHUD");
    res.set("InternalName", "glasshud");
    res.set("OriginalFilename", if top { "glasshud_top.exe" } else { "glasshud.exe" });
    res.set("LegalCopyright", "");
    if let Err(e) = res.compile() {
        println!("cargo:warning=resources not embedded: {e}");
    }
}
