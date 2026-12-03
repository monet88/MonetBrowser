//! The personal space: everything kept in this machine's own files.
//! Visible only to `crate::space`; everyone else goes through its facade.

pub(in crate::space) mod automation;
pub(in crate::space) mod bookmarks;
pub(crate) mod cookies;
pub(in crate::space) mod extensions;
pub(in crate::space) mod folders;
pub(crate) mod profile;
pub(crate) mod protect;
pub(in crate::space) mod proxy;
pub(crate) mod seal;
pub(in crate::space) mod tags;
pub(in crate::space) mod templates;
pub(in crate::space) mod trash;
