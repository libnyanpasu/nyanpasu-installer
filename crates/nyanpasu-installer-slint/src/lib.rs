//! Slint frontend of the installer. Only the visual draft exists so far.

pub mod ui {
    slint::include_modules!();
}

// Not called yet: the draft only renders headless. The real window will use it.
use i_slint_backend_winit as _;

#[cfg(test)]
mod render_tests;
