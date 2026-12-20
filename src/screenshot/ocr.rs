//! LumaShot-compatible offline OCR client.
//! The worker, ONNX Runtime DLL and models are shipped beside claunch2.exe:
//!   lumashot_ocr_worker.exe, onnxruntime.dll, ocr/det.onnx,
//!   ocr/rec.onnx, ocr/dictionary.txt.

use crate::screenshot::pin::OcrWord;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::Foundation::{CloseHandle, DuplicateHandle, HANDLE, DUPLICATE_SAME_ACCESS, TRUE};
use windows::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_WRITE, PAGE_READWRITE};
use windows::Win32::System::Pipes::{CreatePipe, PeekNamedPipe};
use windows::Win32::System::Memory::{VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE};
use windows::Win32::System::Threading::{GetProcessId, OpenProcess, PROCESS_DUP_HANDLE, PROCESS_VM_OPERATION, PROCESS_VM_WRITE};
use windows::Win32::System::Threading::{CreateProcessW, CREATE_NO_WINDOW, GetCurrentProcess, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW, WaitForSingleObject, TerminateProcess, CREATE_SUSPENDED};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::Threading::ResumeThread;
use windows::core::{PCWSTR, PWSTR};

const PROTOCOL: u32 = 0x4c4f4302;
const MAX_REPLY: usize = 16 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Request { magic: u32, width: u32, height: u32, reserved: u32, mapping: u64 }

struct WorkerHandles { process: HANDLE, thread: HANDLE, input: HANDLE, output: HANDLE, mapping: HANDLE, remote_ptr: *mut c_void, remote_mapping: HANDLE }
impl WorkerHandles {
    fn new() -> Self { Self { process: HANDLE::default(), thread: HANDLE::default(), input: HANDLE::default(), output: HANDLE::default(), mapping: HANDLE::default(), remote_ptr: null_mut(), remote_mapping: HANDLE::default() } }
}
impl Drop for WorkerHandles {
    fn drop(&mut self) {
        unsafe {
            if !self.process.is_invalid() { let _ = TerminateProcess(self.process, 1); let _ = WaitForSingleObject(self.process, 2000); }
            if !self.remote_ptr.is_null() && !self.process.is_invalid() { let _ = VirtualFreeEx(self.process, self.remote_ptr, 0, MEM_RELEASE); }
            for h in [self.remote_mapping, self.input, self.output, self.mapping, self.thread, self.process] { if !h.is_invalid() { let _ = CloseHandle(h); } }
        }
    }
}

fn read_exact(h: HANDLE, process: HANDLE, mut buf: &mut [u8]) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !buf.is_empty() {
        let mut available = 0u32;
        unsafe {
            PeekNamedPipe(h, None, 0, None, Some(&mut available), None)
                .map_err(|e| format!("OCR worker 管道读取失败: {e}"))?;
        }
        if available == 0 {
            if unsafe { WaitForSingleObject(process, 0) }.0 == 0 { return Err("OCR worker 已退出".into()); }
            if std::time::Instant::now() >= deadline { return Err("OCR worker 响应超时".into()); }
            std::thread::sleep(std::time::Duration::from_millis(10));
            continue;
        }
        let take = (available as usize).min(buf.len());
        let mut n = 0u32;
        unsafe { ReadFile(h, Some(&mut buf[..take]), Some(&mut n), None).map_err(|e| e.to_string())?; }
        if n == 0 { return Err("OCR worker 管道已关闭".into()); }
        buf = &mut buf[n as usize..];
    }
    Ok(())
}
fn write_exact(h: HANDLE, mut buf: &[u8]) -> Result<(), String> {
    while !buf.is_empty() {
        let mut n = 0u32;
        unsafe { WriteFile(h, Some(buf), Some(&mut n), None).map_err(|e| e.to_string())?; }
        if n == 0 { return Err("无法写入 OCR worker".into()); }
        buf = &buf[n as usize..];
    }
    Ok(())
}
fn read_u32(bytes: &[u8], pos: &mut usize) -> Result<u32, String> {
    if *pos + 4 > bytes.len() { return Err("OCR 返回数据截断".into()); }
    let v = u32::from_ne_bytes(bytes[*pos..*pos+4].try_into().unwrap()); *pos += 4; Ok(v)
}
fn read_f32(bytes: &[u8], pos: &mut usize) -> Result<f32, String> {
    if *pos + 4 > bytes.len() { return Err("OCR 返回数据截断".into()); }
    let v = f32::from_ne_bytes(bytes[*pos..*pos+4].try_into().unwrap()); *pos += 4; Ok(v)
}
fn read_string(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    let n = read_u32(bytes, pos)? as usize;
    if n > 1_000_000 || *pos + n * 2 > bytes.len() { return Err("OCR 返回文字无效".into()); }
    let mut u = Vec::with_capacity(n);
    for _ in 0..n { u.push(u16::from_ne_bytes(bytes[*pos..*pos+2].try_into().unwrap())); *pos += 2; }
    Ok(String::from_utf16_lossy(&u))
}
fn worker_path() -> Result<(PathBuf, PathBuf), String> {
    let mut buf = vec![0u16; 32768];
    let n = unsafe { windows::Win32::System::LibraryLoader::GetModuleFileNameW(None, &mut buf) } as usize;
    if n == 0 || n >= buf.len() { return Err("无法定位 OCR worker".into()); }
    let exe = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    let dir = exe.parent().ok_or("无法定位 OCR 目录")?.to_path_buf();
    Ok((dir.join("lumashot_ocr_worker.exe"), dir))
}

pub fn recognize(bgra: Vec<u8>, width: u32, height: u32) -> Result<Vec<OcrWord>, String> {
    if width == 0 || height == 0 || bgra.len() != width as usize * height as usize * 4 { return Err("OCR 图片尺寸无效".into()); }
    let (worker, dir) = worker_path()?;
    let model = dir.join("ocr");
    for p in [&worker, &dir.join("onnxruntime.dll"), &model.join("det.onnx"), &model.join("rec.onnx"), &model.join("dictionary.txt")] {
        if !p.is_file() { return Err(format!("缺少 OCR 文件：{}", p.display())); }
    }
    recognize_worker(&worker, &dir, &bgra, width, height)
}

fn recognize_worker(worker: &PathBuf, dir: &PathBuf, bgra: &[u8], width: u32, height: u32) -> Result<Vec<OcrWord>, String> {
    unsafe {
        let mut handles = WorkerHandles::new();
        let mut sa = windows::Win32::Security::SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<windows::Win32::Security::SECURITY_ATTRIBUTES>() as u32, bInheritHandle: TRUE, ..Default::default() };
        let mut in_read = HANDLE::default(); let mut in_write = HANDLE::default();
        CreatePipe(&mut in_read, &mut in_write, Some(&mut sa), 65536).map_err(|e| e.to_string())?;
        let mut out_read = HANDLE::default(); let mut out_write = HANDLE::default();
        CreatePipe(&mut out_read, &mut out_write, Some(&mut sa), 65536).map_err(|e| e.to_string())?;
        handles.input = in_write; handles.output = out_read;
        let _ = windows::Win32::Foundation::SetHandleInformation(in_write, windows::Win32::Foundation::HANDLE_FLAG_INHERIT.0, windows::Win32::Foundation::HANDLE_FLAGS(0));
        let _ = windows::Win32::Foundation::SetHandleInformation(out_read, windows::Win32::Foundation::HANDLE_FLAG_INHERIT.0, windows::Win32::Foundation::HANDLE_FLAGS(0));
        let dir_wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, dwFlags: STARTF_USESTDHANDLES, hStdInput: in_read, hStdOutput: out_write, hStdError: out_write, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        let mut command = String::from("\""); let mut slash_count = 0usize;
        for ch in worker.as_os_str().encode_wide() {
            if ch == b'\\' as u16 { slash_count += 1; continue; }
            if ch == b'"' as u16 { command.extend(std::iter::repeat_n('\\', slash_count*2+1)); command.push('"'); }
            else { command.extend(std::iter::repeat_n('\\', slash_count)); command.push(char::from_u32(ch as u32).unwrap_or(' ')); }
            slash_count=0;
        }
        command.extend(std::iter::repeat_n('\\',slash_count*2));command.push('"');
        let mut cmd:Vec<u16>=command.encode_utf16().chain(std::iter::once(0)).collect();
        let worker_wide:Vec<u16>=worker.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        CreateProcessW(PCWSTR(worker_wide.as_ptr()),Some(PWSTR(cmd.as_mut_ptr())),None,None,true,CREATE_NO_WINDOW|CREATE_SUSPENDED,None,PCWSTR(dir_wide.as_ptr()),&si,&mut pi).map_err(|e|e.to_string())?;
        handles.process=pi.hProcess;handles.thread=pi.hThread;
        let _=CloseHandle(in_read);let _=CloseHandle(out_write);
        let _=ResumeThread(pi.hThread);

        // Share the image using a process-local mapping handle value. A handle
        // value is not portable between processes; DuplicateHandle creates the
        // worker's own value and that value is what the protocol transmits.
        let size=bgra.len();
        let mapping=CreateFileMappingW(HANDLE(-1isize as *mut c_void),None,PAGE_READWRITE,(size as u64>>32) as u32,size as u32,PCWSTR::null()).map_err(|e|e.to_string())?;
        handles.mapping=mapping;
        let view=MapViewOfFile(mapping,FILE_MAP_WRITE,0,0,size);
        if view.Value.is_null(){return Err("无法映射 OCR 图像".into());}
        std::ptr::copy_nonoverlapping(bgra.as_ptr(),view.Value as *mut u8,size);let _=UnmapViewOfFile(view);
        let mut remote=HANDLE::default();
        DuplicateHandle(GetCurrentProcess(),mapping,pi.hProcess,&mut remote,0,false,DUPLICATE_SAME_ACCESS).map_err(|e|e.to_string())?;
        handles.remote_mapping=remote;
        let request=Request{magic:PROTOCOL,width,height,reserved:0,mapping:remote.0 as usize as u64};
        write_exact(in_write,std::slice::from_raw_parts((&request as *const Request) as *const u8,std::mem::size_of::<Request>()))?;
        let mut size_buf=[0u8;4];read_exact(out_read,pi.hProcess,&mut size_buf)?;
        let reply_size=u32::from_ne_bytes(size_buf) as usize;
        if reply_size==0||reply_size>MAX_REPLY{return Err("OCR 返回数据过大".into());}
        let mut data=vec![0u8;reply_size];read_exact(out_read,pi.hProcess,&mut data)?;
        decode_reply(&data)
    }
}

fn decode_reply(data: &[u8]) -> Result<Vec<OcrWord>, String> {
    let mut pos = 0; if read_u32(data, &mut pos)? != PROTOCOL { return Err("OCR worker 协议版本不匹配".into()); }
    let error = read_string(data, &mut pos)?; if !error.is_empty() { return Err(error); }
    let lines = read_u32(data, &mut pos)? as usize; if lines > 10000 { return Err("OCR 行数无效".into()); }
    let mut words = Vec::new();
    for line_index in 0..lines {
        if pos + 4*5 + 16 > data.len() { return Err("OCR 行数据截断".into()); }
        pos += 16; let _confidence = read_f32(data, &mut pos)?; pos += 32;
        let count = read_u32(data, &mut pos)? as usize;
        for _ in 0..count {
            if pos + 16 + 4 > data.len() { return Err("OCR 词框数据截断".into()); }
            let left = f32::from_ne_bytes(data[pos..pos+4].try_into().unwrap());
            let top = f32::from_ne_bytes(data[pos+4..pos+8].try_into().unwrap());
            let right = f32::from_ne_bytes(data[pos+8..pos+12].try_into().unwrap());
            let bottom = f32::from_ne_bytes(data[pos+12..pos+16].try_into().unwrap()); pos += 16;
            pos += 4; let text = read_string(data, &mut pos)?;
            if !text.is_empty() { words.push(OcrWord { text, rect: (left, top, right, bottom), line: line_index as u32 }); }
        }
    }
    Ok(words)
}
