//! The operating system seam of `myclient`: the Wi-Fi tuning held for a stream. Callers
//! use these functions only, so a Windows or macOS port adds a branch here and touches nothing
//! else. Input capture has the same kind of seam in `myinput`, audio output
//! in `mss-player`.

/// Wi-Fi power save off and background scans stopped for one stream turn. Returns a guard
/// that restores the settings when dropped, and a hint when something could not be changed.
#[cfg(target_os = "linux")]
pub fn tune_wifi() -> (Option<impl Sized>, Option<String>) {
    super::wifi_guard::engage(super::wifi_guard::Nmcli)
}

/// No Wi-Fi tuning on this system yet: nothing is changed and no hint is shown.
#[cfg(not(target_os = "linux"))]
pub fn tune_wifi() -> (Option<()>, Option<String>) {
    (None, None)
}
