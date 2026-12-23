//! Diagnostic scanner, driver audit, PCI interrupt audit, NVIDIA audit, and `.nip` export.

pub mod driver_audit;
pub mod interrupt_audit;
pub mod known_drivers;
pub mod nvidia_audit;
pub mod nvidia_nip;
pub mod scanner;

pub use driver_audit::{
    AuditedBinding, AuditedDriver, AuditedFilter, BlockerKind, DriverAudit, DriverOrigin,
    DriverReport, MemoryIntegrityBlocker, NetworkReport,
};
pub use interrupt_audit::{
    AuditedInterrupt, DISABLED_PROBLEM, InterruptAudit, MsiClassification, MsiStatus, UNDO_ADVICE,
    classify_pci_device, verdict,
};
pub use known_drivers::{DriverProblem, DriverVersion, KnownDriver, KnownDrivers};
pub use nvidia_audit::{
    NvidiaAudit, NvidiaCacheFault, NvidiaCacheProfile, NvidiaCacheValue, NvidiaEffectiveValue,
    NvidiaGame, NvidiaGameProgram, NvidiaKeySetting, NvidiaProfileRole, NvidiaProfileValues,
    NvidiaReport, NvidiaService, NvidiaTweakLine, NvidiaTweakState, NvidiaUserValue,
};
pub use nvidia_nip::{NvidiaNip, NvidiaNipLeftOut};
pub use scanner::{ScanFinding, ScanResult, Scanner, Severity};
