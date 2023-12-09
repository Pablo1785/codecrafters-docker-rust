use std::{ffi::CString, path::{Path, PathBuf}};
use anyhow::{anyhow, Result, Context};

pub struct Sandbox {
    pub root_path: PathBuf,
}

impl Sandbox {
    pub fn new(root_path: impl AsRef<Path>) -> Result<Self> {
        let root_path = root_path.as_ref();
        if !root_path.exists() {
            std::fs::create_dir(root_path)
                .with_context(|| "Creating root directory for mydocker")?;
        }
        let dev = root_path.join("dev");

        // Create /dev/null
        if !dev.exists() {
            std::fs::create_dir(&dev)
                .with_context(|| "Creating dev directory in the root directory of mydocker")?;
        }

        let null = dev.join("null");
        if !null.exists() {
            std::fs::File::create(null)
                .with_context(|| "Creating null file in /dev/ of root directory of mydocker")?;
        }
        Ok(Self {
            root_path: root_path.to_owned(),
        })
    }

    fn sandbox_files(&self) -> Result<()> {
        let chroot_path =
            CString::new(self.root_path.to_str().expect(
                "Programmer error - child process root directory path must be valid UTF-8",
            ))?;
        let chroot_success_code = unsafe { libc::chroot(chroot_path.as_ptr()) };
        if chroot_success_code != 0 {
            let os_err = std::io::Error::last_os_error();
            return Err(anyhow!("chroot failed, last OS error: {}", os_err));
        }
        Ok(())
    }

    fn sandbox_processes() -> Result<()> {
        let unshare_success_code = unsafe { libc::unshare(libc::CLONE_NEWPID) };
        if unshare_success_code != 0 {
            let os_err = std::io::Error::last_os_error();
            return Err(anyhow!("unshare failed, last OS error: {}", os_err));
        }
        Ok(())
    }

    fn copy_binary(&self, command: &str) -> Result<()> {
        let bin_target = self.root_path.join(
            command
                .strip_prefix("/")
                .ok_or_else(|| anyhow!("Binary must start with '/'. Binary path: {}", command))?,
        );
        std::fs::create_dir_all(
            bin_target
                .parent()
                .ok_or_else(|| anyhow!("No parent dir for target: {}", bin_target.display()))?,
        )?;
        std::fs::copy(command, &bin_target)
            .with_context(|| {
                format!(
                    "Copying binary to mydocker root. Target: {}",
                    bin_target.display()
                )
            })
            .map(|_| ())
    }

    fn run_command(command: &str, command_args: &[String]) -> Result<std::process::Output> {
        let output = std::process::Command::new(command)
            .args(command_args)
            .output()
            .with_context(|| format!("Tried running {} with args: {:?}", command, command_args))?;

        let std_out = std::str::from_utf8(&output.stdout)?.trim();
        println!("{}", std_out);
        let std_err = std::str::from_utf8(&output.stderr)?.trim();
        eprintln!("{}", std_err);
        Ok(output)
    }

    pub fn run(&self, command: &str, command_args: &[String]) -> Result<()> {
        self.copy_binary(&command)?;

        self.sandbox_files()?;

        Self::sandbox_processes()?;

        if let Some(child_exit_code) = Self::run_command(&command, &command_args)?.status.code() {
            std::process::exit(child_exit_code)
        }
        Ok(())
    }
}