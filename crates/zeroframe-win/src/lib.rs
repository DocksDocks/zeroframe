#![cfg_attr(not(windows), allow(dead_code, unused_imports))]

#[cfg(windows)]
pub mod accounts;
#[cfg(windows)]
pub mod appx;
#[cfg(windows)]
pub mod checklist_sources;
#[cfg(windows)]
pub mod default_user_hive;
#[cfg(windows)]
pub mod defender;
#[cfg(windows)]
pub mod device_control;
#[cfg(windows)]
pub mod device_drivers;
#[cfg(windows)]
pub mod devnodes;
#[cfg(windows)]
pub mod displays;
#[cfg(windows)]
pub mod driver_catalog;
#[cfg(windows)]
pub mod firewall;
#[cfg(windows)]
pub mod management;
#[cfg(windows)]
pub mod memory_agent;
#[cfg(windows)]
pub mod net_adapters;
#[cfg(windows)]
pub mod nvapi;
#[cfg(windows)]
pub mod onedrive;
#[cfg(windows)]
pub mod optional_features;
#[cfg(windows)]
pub mod pci_devices;
#[cfg(windows)]
pub mod pointer;
#[cfg(windows)]
pub mod power;
#[cfg(windows)]
pub mod powershell;
#[cfg(windows)]
pub mod processes;
#[cfg(windows)]
pub mod qos;
#[cfg(windows)]
pub mod registry;
#[cfg(windows)]
pub mod restart;
#[cfg(windows)]
pub mod scan_sources;
#[cfg(windows)]
pub mod scheduled_tasks;
#[cfg(windows)]
pub mod security;
#[cfg(windows)]
pub mod services;
#[cfg(windows)]
pub mod shell;
#[cfg(windows)]
pub mod windows_platform;
#[cfg(windows)]
pub mod windows_update;
#[cfg(windows)]
pub mod winsqlite3;
#[cfg(windows)]
pub mod wmi;
