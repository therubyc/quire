//! Quire-Kern: alles, was nicht zur Oberfläche gehört.
//! Wird von der Desktop-App (Tauri) und später auch vom iPhone-Port genutzt.

pub mod gmail;
pub mod mime;
pub mod scanner;
pub mod store;
pub mod sync;
pub mod unsub;

pub type Result<T> = std::result::Result<T, String>;

pub(crate) fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}
