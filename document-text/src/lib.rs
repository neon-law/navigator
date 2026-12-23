//! The text of a Project document, read on the machine that holds its bytes.
//!
//! [`ocr`] reads a scan with Poppler and Tesseract, [`pages`] reads a text
//! layer, [`passages`] cuts either into passages that keep their page and
//! offsets, and [`outline`] writes the summary and key fields a Firm with no
//! configured model gets. Nothing here opens a network connection.

pub mod ocr;
pub mod outline;
pub mod pages;
pub mod passages;
mod process;
