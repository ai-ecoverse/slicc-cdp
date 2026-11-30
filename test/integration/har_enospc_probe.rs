use std::env;

#[cfg(unix)]
mod disk {
    use serde_json::{json, Value};
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Seek, SeekFrom, Write};
    use std::mem::MaybeUninit;
    use std::os::fd::AsRawFd;
    use std::path::Path;

    const MIB: u64 = 1024 * 1024;
    const BLOCK: [u8; 64 * 1024] = [0; 64 * 1024];

    fn line(label: &str, phase: &str, observation: Value) {
        println!(
            "HAR-STREAM-PROBE {}",
            json!({"probe":"enospc", "case":label, "phase":phase, "observation":observation})
        );
    }

    fn free(volume: &File) -> io::Result<u64> {
        let mut buf = MaybeUninit::uninit();
        if unsafe { libc::fstatvfs(volume.as_raw_fd(), buf.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let v = unsafe { buf.assume_init() };
        Ok((v.f_bavail as u64).saturating_mul(v.f_frsize as u64))
    }

    #[cfg(target_os = "linux")]
    fn limited(volume: &File) -> io::Result<bool> {
        let mut buf = MaybeUninit::uninit();
        if unsafe { libc::fstatfs(volume.as_raw_fd(), buf.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let v = unsafe { buf.assume_init() };
        Ok(v.f_type == libc::TMPFS_MAGIC
            && (v.f_blocks as u64).saturating_mul(v.f_bsize as u64) == 8 * MIB)
    }

    #[cfg(not(target_os = "linux"))]
    fn limited(_: &File) -> io::Result<bool> {
        Ok(false)
    }

    #[cfg(target_os = "linux")]
    fn sync_volume(volume: &File) -> io::Result<()> {
        if unsafe { libc::syncfs(volume.as_raw_fd()) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn sync_volume(volume: &File) -> io::Result<()> {
        volume.sync_all()
    }

    fn error(e: io::Error) -> Value {
        json!({"kind":format!("{:?}", e.kind()), "rawOsError":e.raw_os_error(), "message":e.to_string(), "storageFull":e.kind()==io::ErrorKind::StorageFull})
    }

    fn outcome<T>(r: io::Result<T>) -> Value {
        match r {
            Ok(_) => json!({"ok":true}),
            Err(e) => error(e),
        }
    }

    fn writes(file: &mut File, cap: u64) -> Value {
        let mut bytes = 0;
        let mut short = Vec::new();
        while bytes < cap {
            match file.write(&BLOCK) {
                Ok(0) => {
                    return json!({"bytesWritten":bytes, "shortCounts":short, "zeroWrite":true})
                }
                Ok(n) => {
                    bytes += n as u64;
                    if n < BLOCK.len() {
                        short.push(n);
                    }
                }
                Err(e) => {
                    return json!({"bytesWritten":bytes, "shortCounts":short, "offsetAtFailure":file.stream_position().ok(), "lengthAtFailure":file.metadata().ok().map(|m| m.len()), "failure":error(e)})
                }
            }
        }
        json!({"bytesWritten":bytes, "shortCounts":short, "reachedCap":true})
    }

    struct Trial<'a> {
        label: String,
        dir: &'a Path,
        volume: &'a File,
        exclusive: bool,
    }

    impl Trial<'_> {
        fn phase(&self, name: &str, op: impl FnOnce() -> Value) -> io::Result<()> {
            let before = free(self.volume)?;
            let result = op();
            line(
                &self.label,
                name,
                json!({"freeBefore":before, "freeAfter":free(self.volume)?, "result":result}),
            );
            Ok(())
        }

        fn open(&self, name: &str) -> io::Result<File> {
            OpenOptions::new()
                .write(true)
                .create(true)
                .create_new(self.exclusive)
                .truncate(false)
                .open(self.dir.join(name))
        }

        fn operations(&self, when: &str) -> io::Result<()> {
            self.phase(&format!("{when}-empty"), || {
                outcome(self.open(&format!("{when}-empty")))
            })?;
            self.phase(&format!("{when}-4k"), || {
                outcome(
                    self.open(&format!("{when}-4k"))
                        .and_then(|mut f| f.write_all(&BLOCK[..4096])),
                )
            })?;
            self.phase(&format!("{when}-rename"), || {
                outcome(fs::rename(
                    self.dir.join(when),
                    self.dir.join(format!("{when}-renamed")),
                ))
            })
        }

        fn run(&self, reserve: &str, prealloc: &str) -> io::Result<()> {
            let reserve_path = self.dir.join("reserve");
            let path = self.dir.join("fill");
            for name in ["full", "released"] {
                File::create_new(self.dir.join(name))?.write_all(b"rename me")?;
            }
            let mut f = self.open("fill")?;
            let mut reserved = File::create_new(&reserve_path)?;
            self.phase("reserve-16MiB", || match reserve {
                "zeros" => writes(&mut reserved, 16 * MIB),
                "sparse" => outcome(reserved.set_len(16 * MIB)),
                "partial" => match reserved.set_len(16 * MIB) {
                    Ok(()) => writes(&mut reserved, MIB),
                    Err(e) => error(e),
                },
                _ => Value::Null,
            })?;
            drop(reserved);
            self.phase("preallocate-1MiB", || match prealloc {
                "zeros" => writes(&mut f, MIB),
                "sparse" => outcome(f.set_len(MIB)),
                _ => Value::Null,
            })?;
            f.seek(SeekFrom::Start(0))?;
            self.phase("fill-64KiB", || writes(&mut f, 16 * MIB))?;
            self.phase("sync-after-write", || outcome(f.sync_all()))?;
            self.operations("full")?;
            self.phase("release-reserve", || outcome(fs::remove_file(reserve_path)))?;
            self.operations("released")?;
            drop(f);
            self.phase("unlink-fill", || outcome(fs::remove_file(path)))?;
            self.phase("sync-volume", || outcome(sync_volume(self.volume)))
        }
    }

    pub fn run(dir: &Path) -> io::Result<()> {
        let volume = File::open(dir)?;
        if !limited(&volume)? || fs::read_dir(dir)?.next().is_some() {
            println!("HAR-STREAM-PROBE probe=enospc skipped reason=not-empty-dedicated-8MiB-tmpfs");
            return Ok(());
        }
        line(
            "default-temp",
            "free",
            json!(free(&File::open(std::env::temp_dir())?)?),
        );
        for exclusive in [false, true] {
            for (reserve, prealloc) in [
                ("none", "none"),
                ("sparse", "sparse"),
                ("sparse", "zeros"),
                ("partial", "none"),
                ("zeros", "none"),
            ] {
                let label = format!("excl={exclusive},reserve={reserve},prealloc={prealloc}");
                let path = dir.join(&label);
                fs::create_dir(&path)?;
                let t = Trial {
                    dir: &path,
                    volume: &volume,
                    label,
                    exclusive,
                };
                if let Err(e) = t.run(reserve, prealloc) {
                    line(&t.label, "error", error(e));
                }
                fs::remove_dir_all(path)?;
            }
        }
        Ok(())
    }
}

#[test]
fn har_enospc_probe() {
    let Some(directory) = env::var_os("HAR_ENOSPC_PROBE_DIR") else {
        return;
    };
    #[cfg(unix)]
    if let Err(e) = disk::run(std::path::Path::new(&directory)) {
        println!("HAR-STREAM-PROBE probe=enospc error={e}");
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
        println!("HAR-STREAM-PROBE probe=enospc skipped reason=requires-tmpfs");
    }
}
