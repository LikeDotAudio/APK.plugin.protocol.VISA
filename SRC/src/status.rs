// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
use pyo3::prelude::*;
use crate::pyvisa_wrapper::execute_query;

#[pyfunction]
// Inline comment: Logic for status
pub fn status(py: Python<'_>, resource_name: &str) -> PyResult<String> {
    execute_query(py, resource_name, "*STB?")
}
