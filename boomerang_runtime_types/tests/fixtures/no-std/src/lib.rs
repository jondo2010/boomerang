#![no_std]
//! Independent consumer of borrowed deployment contracts.

//!
//! ## Feature flags
#![doc = document_features::document_features!()]

use boomerang_runtime_types::image::{EnclaveImage, EnclaveImageView, ImageValidationError};

/// Validates an image without runtime state or owned backing tables.
pub fn validate<'a>(
    image: EnclaveImage<'a>,
) -> Result<EnclaveImageView<'a>, ImageValidationError<'a>> {
    EnclaveImageView::new(image)
}
