//! Checks of a `SandboxSpec` before anything is created: the profile name,
//! bounded explicit roots, executable, cwd and temp inside the grants, and
//! no overlap between code, data and writable roots.

use std::{
    ffi::OsStr,
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};

use super::{acl, invalid, SandboxSpec};

pub(super) fn validate_profile_name(name: &str) -> io::Result<()> {
    if !name.starts_with("DODGED.")
        || name.len() > 64
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
    {
        return Err(invalid("invalid DODGED AppContainer profile name"));
    }
    Ok(())
}

pub(super) fn validate_spec(spec: &SandboxSpec) -> io::Result<()> {
    validate_profile_name(&spec.profile_name)?;
    if spec.read_only.len()
        + spec.data_read_only.len()
        + spec.shared_data_read_only.len()
        + spec.writable.len()
        > 64
        || spec.read_only.is_empty()
        || spec.writable.is_empty()
        || spec.read_inputs.len() > 256
    {
        return Err(invalid("sandbox needs bounded explicit read/write roots"));
    }
    for path in spec
        .read_only
        .iter()
        .chain(&spec.data_read_only)
        .chain(&spec.shared_data_read_only)
        .chain(&spec.writable)
        .chain([
            &spec.executable,
            &spec.working_directory,
            &spec.temp_directory,
        ])
    {
        acl::validate_path(path)?;
    }
    if !spec.executable.is_file()
        || !spec.working_directory.is_dir()
        || !spec.temp_directory.is_dir()
        || spec.writable.iter().any(|p| !p.is_dir())
    {
        return Err(invalid("invalid sandbox executable or working directories"));
    }
    let covers = |roots: &[PathBuf], path: &Path| -> io::Result<bool> {
        let path = std::fs::canonicalize(path)?;
        for root in roots {
            let root = std::fs::canonicalize(root)?;
            if same_path(&path, &root) || (root.is_dir() && within(&path, &root)) {
                return Ok(true);
            }
        }
        Ok(false)
    };
    if !covers(&spec.read_only, &spec.executable)?
        || !covers(&spec.writable, &spec.temp_directory)?
        || !(covers(&spec.read_only, &spec.working_directory)?
            || covers(&spec.data_read_only, &spec.working_directory)?
            || covers(&spec.shared_data_read_only, &spec.working_directory)?
            || covers(&spec.writable, &spec.working_directory)?)
    {
        return Err(invalid("executable, cwd or temp is outside sandbox grants"));
    }
    // An ancestor code grant would otherwise silently make data executable;
    // an ancestor writable grant would make immutable inputs mutable.
    for (left, right) in [
        (&spec.read_only, &spec.data_read_only),
        (&spec.read_only, &spec.shared_data_read_only),
        (&spec.read_only, &spec.writable),
        (&spec.data_read_only, &spec.writable),
        (&spec.data_read_only, &spec.shared_data_read_only),
        (&spec.shared_data_read_only, &spec.writable),
    ] {
        for left in left {
            let left = std::fs::canonicalize(left)?;
            for right in right {
                let right = std::fs::canonicalize(right)?;
                if within(&left, &right) || within(&right, &left) {
                    return Err(invalid("sandbox code, data and writable roots overlap"));
                }
            }
        }
    }
    Ok(())
}

fn same_component(a: &OsStr, b: &OsStr) -> bool {
    let a: Vec<u16> = a.encode_wide().collect();
    let b: Vec<u16> = b.encode_wide().collect();
    unsafe {
        CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1)
            == CSTR_EQUAL
    }
}
fn same_path(a: &Path, b: &Path) -> bool {
    a.components().count() == b.components().count() && within(a, b)
}
fn within(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components().all(|part| {
        parts
            .next()
            .is_some_and(|other| same_component(part.as_os_str(), other.as_os_str()))
    })
}
