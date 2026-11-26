//! dumpveil: scrub personal data out of SQL dumps.
//!
//! The pipeline is: [`lexer`] splits a dump into statements and COPY rows without
//! loading it into memory, [`sql`] and [`copy`] parse the data-carrying parts,
//! [`detect`] recognises PII, [`scan`] profiles columns, [`transform`] produces keyed
//! deterministic fakes and [`scrub`] splices them back in byte-exactly.

pub mod config;
pub mod copy;
pub mod detect;
pub mod lexer;
pub mod report;
pub mod scan;
pub mod schema;
pub mod scrub;
pub mod sha256;
pub mod sql;
pub mod transform;
