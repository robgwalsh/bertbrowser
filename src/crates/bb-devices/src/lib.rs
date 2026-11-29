//! Phones, cameras and media players reached over MTP, browsed as folders.
//!
//! Three layers. [`DeviceSession`] is one device's objects by id, the seam every other part uses and
//! the one the tests fake. [`Devices`] turns `::mtp\<key>\...` paths into objects through a cache of
//! listings, since MTP knows ids, not paths. [`DeviceAwareFileSystemService`] makes a device look like
//! a folder to everything that lists directories, the same decorator trick archives use.
//!
//! **Why this is faster than Explorer**, and the rules that keep it so: a folder is one bulk
//! property read, never a read per object; a thumbnail is the device's own small one, never the
//! whole photo; and a listing never waits behind thumbnails (see `wpd`).

mod aware;
mod browser;
pub mod fake;
mod model;
mod session;
mod thumbs;
mod transfer;
pub mod wpd;

pub use transfer::{DeviceTransferExecutor, DeviceTransferProbe};

pub use aware::DeviceAwareFileSystemService;
pub use browser::Devices;
pub use model::{DeviceGoneError, DeviceInfo, DeviceObject};
pub use session::{ChangeListener, DeviceSession, DeviceSource, NoDevices};
pub use thumbs::DeviceThumbCache;

pub use bb_base::devices::{DevicePath, is_device_path};
