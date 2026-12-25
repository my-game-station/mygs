//! General USB device forwarding (build list 107): the device's machine hands a socket to its
//! kernel's `usbip-host` driver, the host hands one to `vhci-hcd`, and `relay` carries the
//! kernels' USB/IP bytes between them over a QUIC stream of the paired connection. No TCP
//! listener, no USB/IP parsing, no module loading and no driver binding: that root-level setup
//! is the owner's (see the README).
mod device;
mod kernel;
mod relay;
pub use device::*;
pub use kernel::*;
pub use relay::*;

/// A host lists this while its owner has `hosting.usb_forwarding` on.
pub const CAPABILITY: &str = "usb-forward-v1";
/// The feature route a device asks on: `POST` with a `UsbDevice` body, answered
/// `{"state": "waiting" | "allowed" | "denied"}`.
pub const ROUTE: &str = "/mygs/v1/usb/forward";
