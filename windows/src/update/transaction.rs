use std::{fs, io, path::Path};

pub(super) const FILES: &[&str] = &["mouse-keyboard.exe", "uninstall.exe", "LICENSE"];

pub(super) fn replace(
    target: &Path,
    staged: &Path,
    backup: &Path,
    start: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    replace_with(
        target,
        staged,
        backup,
        |from, to| fs::rename(from, to),
        start,
    )
}

fn replace_with(
    target: &Path,
    staged: &Path,
    backup: &Path,
    mut install_file: impl FnMut(&Path, &Path) -> io::Result<()>,
    start: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    fs::create_dir(backup)?;
    let mut saved = Vec::new();
    let mut replaced = Vec::new();
    let result = (|| {
        for &name in FILES {
            let staged_file = staged.join(name);
            if !staged_file.symlink_metadata()?.is_file() {
                return Err(io::Error::other("Invalid staged installer payload"));
            }
            match fs::copy(target.join(name), backup.join(name)) {
                Ok(_) => saved.push(name),
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound && name != "mouse-keyboard.exe" => {}
                Err(error) => return Err(error),
            }
        }
        for &name in FILES {
            install_file(&staged.join(name), &target.join(name))?;
            replaced.push(name);
        }
        start()
    })();
    if let Err(error) = result {
        let mut restore_error = None;
        for name in replaced.into_iter().rev() {
            let destination = target.join(name);
            let restored = if saved.contains(&name) {
                fs::rename(backup.join(name), destination)
            } else {
                fs::remove_file(destination)
            };
            if let Err(error) = restored {
                restore_error = Some(error);
            }
        }
        if let Some(restore_error) = restore_error {
            return Err(io::Error::other(format!(
                "{error}; recovery needs the backup at {}: {restore_error}",
                backup.display()
            )));
        }
        let _ = fs::remove_dir_all(backup);
        return Err(error);
    }
    let _ = fs::remove_dir_all(backup);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_previous_files_on_launch_failure_and_commits_after_ready() {
        let test = tempfile::tempdir().unwrap();
        let old = test.path().join("old");
        let staged = test.path().join("stage");
        let backup = test.path().join("backup");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&staged).unwrap();
        for name in FILES {
            fs::write(old.join(name), b"old").unwrap();
            fs::write(staged.join(name), b"new").unwrap();
        }
        assert!(replace(&old, &staged, &backup, || {
            assert_eq!(fs::read(old.join(FILES[0])).unwrap(), b"new");
            Err(io::Error::other("new process never became ready"))
        })
        .is_err());
        assert!(!backup.exists());
        for name in FILES {
            assert_eq!(fs::read(old.join(name)).unwrap(), b"old");
            fs::write(staged.join(name), b"new").unwrap();
        }
        replace(&old, &staged, &backup, || Ok(())).unwrap();
        assert_eq!(fs::read(old.join(FILES[0])).unwrap(), b"new");
        assert!(!backup.exists());
    }

    #[test]
    fn install_failure_before_replacement_preserves_previous_files() {
        let test = tempfile::tempdir().unwrap();
        let old = test.path().join("old");
        let staged = test.path().join("stage");
        let backup = test.path().join("backup");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&staged).unwrap();
        for name in FILES {
            fs::write(old.join(name), b"old").unwrap();
        }
        fs::write(staged.join(FILES[0]), b"new").unwrap();
        assert!(replace(&old, &staged, &backup, || panic!("unexpected launch")).is_err());
        for name in FILES {
            assert_eq!(fs::read(old.join(name)).unwrap(), b"old");
        }
    }
    #[test]
    fn restores_files_after_a_partial_install() {
        let test = tempfile::tempdir().unwrap();
        let old = test.path().join("old");
        let staged = test.path().join("stage");
        let backup = test.path().join("backup");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&staged).unwrap();
        for name in FILES {
            fs::write(old.join(name), b"old").unwrap();
            fs::write(staged.join(name), b"new").unwrap();
        }
        assert!(replace_with(
            &old,
            &staged,
            &backup,
            |from, to| {
                if to.ends_with("uninstall.exe") {
                    assert_eq!(fs::read(old.join("mouse-keyboard.exe")).unwrap(), b"new");
                    return Err(io::Error::other("second replacement failed"));
                }
                fs::rename(from, to)
            },
            || panic!("unexpected launch")
        )
        .is_err());
        for name in FILES {
            assert_eq!(fs::read(old.join(name)).unwrap(), b"old");
        }
        assert!(!backup.exists());
    }

    #[cfg(windows)]
    #[test]
    fn locked_destination_after_first_replacement_rolls_back_original_executable() {
        use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};

        let test = tempfile::tempdir().unwrap();
        let old = test.path().join("old");
        let staged = test.path().join("stage");
        let backup = test.path().join("backup");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&staged).unwrap();
        for name in FILES {
            fs::write(old.join(name), b"old").unwrap();
            fs::write(staged.join(name), b"new").unwrap();
        }
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(old.join("uninstall.exe"))
            .unwrap();
        assert!(replace(&old, &staged, &backup, || panic!("unexpected launch")).is_err());
        drop(lock);
        for name in FILES {
            assert_eq!(fs::read(old.join(name)).unwrap(), b"old");
        }
        assert!(!staged.join("mouse-keyboard.exe").exists());
        assert!(!backup.exists());
    }
}
