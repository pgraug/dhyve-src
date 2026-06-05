#[derive(Debug)]
pub struct VmHandle {
    fd: std::os::fd::RawFd,
}

const PAGE_SIZE: usize = 4096;

impl VmHandle {
    #[cfg(target_os = "freebsd")]
    pub fn open(name: &str) -> anyhow::Result<Self> {
        let path = format!("/dev/vmm/{}", name);
        let fd = unsafe { libc::open(path.as_ptr() as *const i8, libc::O_RDWR) };
        if fd < 0 {
            anyhow::bail!("failed to open {}", path);
        }

        Ok(Self { fd })
    }

    #[cfg(not(target_os = "freebsd"))]
    pub fn open(_name: &str) -> anyhow::Result<Self> {
        anyhow::bail!("VmHandle::open is only supported on FreeBSD")
    }

    #[cfg(target_os = "freebsd")]
    pub fn read_gpa(&mut self, gpa: u64, len: usize) -> anyhow::Result<Vec<u8>> {
        self.mmap_gpa(gpa, len, libc::PROT_READ)
    }

    #[cfg(target_os = "freebsd")]
    pub fn write_gpa(&mut self, gpa: u64, data: &[u8]) -> anyhow::Result<()> {
        let len = data.len();
        let aligned_gpa = gpa & !(PAGE_SIZE as u64 - 1);
        let offset = (gpa - aligned_gpa) as usize;
        let map_len = ((offset + len + PAGE_SIZE - 1) / PAGE_SIZE) * PAGE_SIZE;

        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                self.fd,
                aligned_gpa as i64,
            )
        };

        if ptr == libc::MAP_FAILED {
            anyhow::bail!("mmap failed for gpa={:#x} len={}", gpa, len);
        }

        let slice = unsafe { std::slice::from_raw_parts_mut((ptr as *mut u8).add(offset), len) };
        slice.copy_from_slice(data);

        unsafe { libc::munmap(ptr, map_len) };

        Ok(())
    }

    #[cfg(target_os = "freebsd")]
    fn mmap_gpa(&mut self, gpa: u64, len: usize, prot: libc::c_int) -> anyhow::Result<Vec<u8>> {
        let aligned_gpa = gpa & !(PAGE_SIZE as u64 - 1);
        let offset = (gpa - aligned_gpa) as usize;
        let map_len = ((offset + len + PAGE_SIZE - 1) / PAGE_SIZE) * PAGE_SIZE;

        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                map_len,
                prot,
                libc::MAP_SHARED,
                self.fd,
                aligned_gpa as i64,
            )
        };

        if ptr == libc::MAP_FAILED {
            anyhow::bail!("mmap failed for gpa={:#x} len={}", gpa, len);
        }

        let slice = unsafe { std::slice::from_raw_parts((ptr as *const u8).add(offset), len) };
        let result = slice.to_vec();

        unsafe { libc::munmap(ptr, map_len) };

        Ok(result)
    }

    #[cfg(not(target_os = "freebsd"))]
    pub fn read_gpa(&mut self, _gpa: u64, _len: usize) -> anyhow::Result<Vec<u8>> {
        anyhow::bail!("VmHandle::read_gpa is only supported on FreeBSD")
    }

    #[cfg(not(target_os = "freebsd"))]
    pub fn write_gpa(&mut self, _gpa: u64, _data: &[u8]) -> anyhow::Result<()> {
        anyhow::bail!("VmHandle::write_gpa is only supported on FreeBSD")
    }
}

impl Drop for VmHandle {
    #[cfg(target_os = "freebsd")]
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }

    #[cfg(not(target_os = "freebsd"))]
    fn drop(&mut self) {}
}
