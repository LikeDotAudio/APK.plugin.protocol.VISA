// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! ONE lint is allowed crate-wide, only with the `python` feature, and it is
//! not this crate's code: under edition 2024 `unsafe_op_in_unsafe_fn` fires
//! inside pyo3 0.21's `#[pymethods]`/`#[pyfunction]` expansion (E0133 in
//! connect, proxy, error_check, resource_manager, ...). Same rule as LIB.SNMP,
//! AES70, OSC; drop it with the workspace-wide pyo3 upgrade.
#![cfg_attr(feature = "python", allow(unsafe_op_in_unsafe_fn))]
#[cfg(feature = "python")]
use pyo3::prelude::*;

pub mod known_devices;
#[cfg(feature = "python")] pub mod connect;
#[cfg(feature = "python")] pub mod get_idn;
pub mod scan_for_devices;
#[cfg(feature = "python")] pub mod reset;
#[cfg(feature = "python")] pub mod status;
#[cfg(feature = "python")] pub mod error_check;
// NOT gated. The PyVISA sessions inside it are; the error-queue reader is
// plain Rust and `self_test` -- which is never gated -- reads it. PLAN-645.01.
pub mod pyvisa_wrapper;
#[cfg(feature = "python")] pub mod mqtt;
pub mod scanner;
// Every tunable below, from config.ini — see settings.rs for why no number
// lives in code.
pub mod settings;
pub mod bus_topics;
pub mod asset_tags;
// The native VXI-11 client and the one-question exchange over it (or a raw
// SCPI socket, or a serial port) — what the `python3 -c` probe and write were.
pub mod vxi11;
pub mod instrument;
pub mod mdns_zeroconf;
pub mod usb_enumerator;
pub mod serial_hunter;
pub mod serial_publish;
pub mod usbtmc;
// Moved to LIB.BENCH (PLAN-3316.01 step 6.6) so the orchestrator's panel
// builder can read the document without linking this driver. Same path here.
pub use apkaudio_bench::device_doc;
#[cfg(feature = "python")] pub mod resource_manager;
#[cfg(feature = "python")] pub mod proxy;

#[cfg(feature = "python")] use connect::Instrument;
#[cfg(feature = "python")] use resource_manager::ResourceManager;
#[cfg(feature = "python")] use proxy::VisaProxy;

#[cfg(feature = "python")]
#[pymodule]
// Inline comment: Logic for apkaudio_visa
fn apkaudio_visa(_py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<ResourceManager>()?;
    m.add_class::<Instrument>()?;
    m.add_class::<VisaProxy>()?;
    m.add_function(wrap_pyfunction!(reset::reset, m)?)?;
    m.add_function(wrap_pyfunction!(status::status, m)?)?;
    m.add_function(wrap_pyfunction!(error_check::error_check, m)?)?;
    m.add_function(wrap_pyfunction!(mqtt::logic_mqtt_listen::start_mqtt_daemon, m)?)?;
    Ok(())
}

/// This crate's own self test — what it can prove about itself with nothing
/// plugged in. Reached from the bus through `outgoing/selftest_run`; see
/// `apkaudio_contracts::self_test` for the two inputs and the withdrawal the
/// first of them performs. PLAN-459.01.
pub mod self_test;
