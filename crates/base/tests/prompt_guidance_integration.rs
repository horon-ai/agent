//! Exercise the public prompt builders with real cwd/HOME resolution, without
//! changing the parent test process's environment or using provider mocks.
#![cfg(unix)]

#[path = "support/package_text.rs"]
mod package_text;
