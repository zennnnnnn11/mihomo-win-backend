use crate::{Error, Result, native::handle};
use std::{fs::File, marker::PhantomData, os::windows::io::FromRawHandle};
use windows::{
    Win32::{
        Foundation::{
            ERROR_INSUFFICIENT_BUFFER, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation,
        },
        System::{
            Pipes::CreatePipe,
            Threading::{
                InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
                UpdateProcThreadAttribute,
            },
        },
    },
    core::Owned,
};

pub(super) struct Capture {
    input: File,
    out: (File, File),
    err_reader: Option<File>,
    err_writer: File,
}

fn pipe() -> Result<(File, File)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: Both output slots are writable. Default security makes both ends private.
    unsafe { CreatePipe(&raw mut read, &raw mut write, None, 0)? };
    // SAFETY: The successful call transferred the synchronous read handle.
    let read = unsafe { File::from_raw_handle(read.0) };
    // SAFETY: The independently owned synchronous write handle is also closed by File.
    let write = unsafe { File::from_raw_handle(write.0) };
    Ok((read, write))
}

impl Capture {
    pub(super) fn both() -> Result<Self> {
        let (reader, writer) = pipe()?;
        Self::new(Some(reader), writer)
    }

    pub(super) fn stdout_only() -> Result<Self> {
        Self::new(None, File::options().write(true).open(r"\\.\NUL")?)
    }

    fn new(err_reader: Option<File>, err_writer: File) -> Result<Self> {
        let pipes = Self {
            input: File::open(r"\\.\NUL")?,
            out: pipe()?,
            err_reader,
            err_writer,
        };
        for raw in pipes.handles() {
            // SAFETY: All three handles belong to pipes and are closed after the launch.
            unsafe { SetHandleInformation(raw, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)? };
        }
        Ok(pipes)
    }
    pub(super) fn handles(&self) -> [HANDLE; 3] {
        [
            handle(&self.input),
            handle(&self.out.1),
            handle(&self.err_writer),
        ]
    }
    pub(super) fn readers(self) -> (Option<File>, Option<File>) {
        (Some(self.out.0), self.err_reader)
    }
}

pub(super) struct Attributes<'a> {
    // Fields drop in declaration order. DeleteProcThreadAttributeList precedes freeing storage.
    list: Owned<LPPROC_THREAD_ATTRIBUTE_LIST>,
    _storage: Vec<usize>,
    _values: PhantomData<&'a [HANDLE]>,
}

impl<'a> Attributes<'a> {
    pub(super) fn new(jobs: &'a [HANDLE; 1], inherit: Option<&'a [HANDLE; 3]>) -> Result<Self> {
        let count = 1 + u32::from(inherit.is_some());
        let mut size = 0;
        // SAFETY: Null buffer requests only the required allocation size.
        let probe = unsafe { InitializeProcThreadAttributeList(None, count, None, &raw mut size) };
        match probe {
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && size != 0 => (),
            Err(e) => return Err(e.into()),
            Ok(()) => return Err(Error::Invalid("attribute list size")),
        }
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let raw = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        // SAFETY: Pointer-aligned allocation spans at least size bytes for this count.
        unsafe { InitializeProcThreadAttributeList(Some(raw), count, None, &raw mut size)? };
        // SAFETY: This initialized list requires one deletion while storage is alive.
        let list = unsafe { Owned::new(raw) };
        let attrs = Self {
            list,
            _storage: storage,
            _values: PhantomData,
        };
        attrs.add(PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs)?;
        if let Some(handles) = inherit {
            attrs.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles)?;
        }
        Ok(attrs)
    }
    fn add(&self, key: u32, values: &'a [HANDLE]) -> Result<()> {
        // SAFETY: Both supported keys take HANDLE arrays. The borrow lasts through list deletion.
        unsafe {
            UpdateProcThreadAttribute(
                self.raw(),
                0,
                key as usize,
                Some(values.as_ptr().cast()),
                size_of_val(values),
                None,
                None,
            )?;
        };
        Ok(())
    }
    pub(super) fn raw(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        *self.list
    }
}
