//! bb-devices' tests: one binary. Everything runs against `FakeDevices` except `real_device`, which
//! is ignored unless asked for and only ever reads.

mod aware_tests;
mod browser_tests;
mod device_path_tests;
mod real_device;
mod thumbs_tests;
mod transfer_tests;
