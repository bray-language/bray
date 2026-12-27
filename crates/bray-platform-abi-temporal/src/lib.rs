//! Temporal platform ABI exports isolated from unrelated platform mechanisms.

#![deny(unsafe_code)]

mod temporal;

pub use temporal::{
    bray_platform_time_observe, bray_platform_time_resolve, bray_platform_time_zone_load,
    bray_platform_time_zone_local, bray_platform_time_zone_name,
};
