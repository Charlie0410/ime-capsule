use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromWindow, CUIAutomation, IAccessible, IUIAutomation,
    IUIAutomationTextPattern, IUIAutomationTextPattern2, IUIAutomationTextRange,
    TextPatternRangeEndpoint_Start, TextUnit_Character, UIA_TextPattern2Id, UIA_TextPatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetCursorPos, GetGUIThreadInfo, OBJID_CARET,
};
use windows::core::Interface;

use crate::ime::foreground_focus_target;

// 100 ms budget allows Chromium/Electron/Win11 Notepad UIA IPC to succeed reliably.
const WORKER_TIMEOUT: Duration = Duration::from_millis(100);

struct LocateRequest {
    seq: u64,
    focus_hwnd: isize,
}

struct LocateResponse {
    seq: u64,
    anchor: Option<CaretAnchor>,
}

#[derive(Debug, Clone, Copy)]
pub struct CaretAnchor {
    pub x: i32,
    pub y: i32,
    pub height: i32,
    pub from_cursor: bool,
}

pub struct CaretLocator {
    req_tx: SyncSender<LocateRequest>,
    res_rx: Receiver<LocateResponse>,
    seq: u64,
}

impl CaretLocator {
    pub fn new() -> Self {
        let (req_tx, req_rx) = mpsc::sync_channel::<LocateRequest>(1);
        let (res_tx, res_rx) = mpsc::channel::<LocateResponse>();

        thread::Builder::new()
            .name("ime-caret-worker".to_string())
            .spawn(move || worker_main(req_rx, res_tx))
            .ok();

        Self {
            req_tx,
            res_rx,
            seq: 0,
        }
    }

    /// 4-tier non-blocking caret locator:
    /// L1: GetGUIThreadInfo (main thread)
    /// L2: MSAA AccessibleObjectFromWindow(OBJID_CARET, CHILDID_SELF) (COM worker thread)
    /// L3: UIA TextPattern2::GetCaretRange + TextPattern::GetSelection (COM worker thread)
    /// L4: GetCursorPos fallback (main thread)
    pub fn locate(&mut self) -> CaretAnchor {
        let fg_info = foreground_focus_target();

        // L1: GetGUIThreadInfo
        if let Some((_fg, tid, _focus)) = fg_info {
            if let Some(anchor) = try_gui_thread_info(tid) {
                return anchor;
            }
        }

        // L2 + L3: COM worker thread with 100 ms budget
        if let Some((_fg, _tid, focus)) = fg_info {
            self.seq += 1;
            let req = LocateRequest {
                seq: self.seq,
                focus_hwnd: focus.0 as isize,
            };
            if self.req_tx.try_send(req).is_ok() {
                if let Some(anchor) = recv_matching(&self.res_rx, self.seq, WORKER_TIMEOUT) {
                    return anchor;
                }
            }
        }

        // L4: Cursor fallback
        cursor_fallback()
    }
}

/// Waits for the answer to request `seq`, discarding late answers to earlier requests
/// that timed out (they describe an old caret position).
fn recv_matching(
    rx: &Receiver<LocateResponse>,
    seq: u64,
    timeout: Duration,
) -> Option<CaretAnchor> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let res = rx.recv_timeout(remaining).ok()?;
        if res.seq == seq {
            return res.anchor;
        }
    }
}

/// Computes the top-left screen position for the indicator placed to the **right**
/// of `anchor`, flipping to the left near the right screen edge and clamping to `rcWork`.
pub fn clamp_to_monitor(
    anchor: CaretAnchor,
    canvas_w: i32,
    canvas_h: i32,
    pill_pad_x_px: i32,
    pill_pad_y_px: i32,
    dpi: u32,
) -> (i32, i32) {
    let pt = POINT {
        x: anchor.x,
        y: anchor.y,
    };
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: core::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let work = if unsafe { GetMonitorInfoW(monitor, &mut mi) }.as_bool() {
        mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    };

    place_in_work_area(
        anchor,
        work,
        canvas_w,
        canvas_h,
        pill_pad_x_px,
        pill_pad_y_px,
        dpi,
    )
}

/// Placement logic of [`clamp_to_monitor`] for a known work area.
fn place_in_work_area(
    anchor: CaretAnchor,
    work: RECT,
    canvas_w: i32,
    canvas_h: i32,
    pill_pad_x_px: i32,
    pill_pad_y_px: i32,
    dpi: u32,
) -> (i32, i32) {
    let dpi_scale = dpi as f32 / 96.0;
    let gap_x = ((if anchor.from_cursor { 14.0 } else { 8.0 }) * dpi_scale).round() as i32;

    // Position the visible pill left edge `gap_x` pixels to the right of the anchor.
    let mut x = anchor.x + gap_x - pill_pad_x_px;
    let visible_right = x + canvas_w - pill_pad_x_px;
    if visible_right > work.right - 4 {
        // Flip to the left side when near the monitor's right edge.
        x = anchor.x - gap_x - (canvas_w - pill_pad_x_px);
    }

    // Vertically align the indicator center with the caret/cursor center.
    let mut y = anchor.y + anchor.height / 2 - canvas_h / 2;

    let min_x = work.left + 4 - pill_pad_x_px;
    let max_x = (work.right - canvas_w + pill_pad_x_px - 4).max(min_x);
    let min_y = work.top + 4 - pill_pad_y_px;
    let max_y = (work.bottom - canvas_h + pill_pad_y_px - 4).max(min_y);

    x = x.clamp(min_x, max_x);
    y = y.clamp(min_y, max_y);
    (x, y)
}

fn is_valid_rect(x: i32, y: i32, w: i32, h: i32) -> bool {
    !(x == 0 && y == 0 && w == 0 && h == 0)
        && !(w == 0 && h == 0)
        && h >= 0
        && h < 500
        && w >= 0
        && w < 500
}

fn try_gui_thread_info(tid: u32) -> Option<CaretAnchor> {
    unsafe {
        let mut gui = GUITHREADINFO {
            cbSize: core::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(tid, &mut gui).is_err() {
            return None;
        }
        if gui.hwndCaret.is_invalid() {
            return None;
        }
        let r = gui.rcCaret;
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if !is_valid_rect(r.left, r.top, w, h) {
            return None;
        }
        let mut pt = POINT {
            x: r.right,
            y: r.top,
        };
        if !ClientToScreen(gui.hwndCaret, &mut pt).as_bool() {
            return None;
        }
        Some(CaretAnchor {
            x: pt.x,
            y: pt.y,
            height: h.max(16),
            from_cursor: false,
        })
    }
}

fn cursor_fallback() -> CaretAnchor {
    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    CaretAnchor {
        x: pt.x,
        y: pt.y,
        height: 18,
        from_cursor: true,
    }
}

fn worker_main(req_rx: Receiver<LocateRequest>, res_tx: Sender<LocateResponse>) {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = hr.is_ok();

        let uia: Option<IUIAutomation> =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();

        while let Ok(req) = req_rx.recv() {
            let focus = HWND(req.focus_hwnd as *mut core::ffi::c_void);
            let mut result = try_msaa(focus);
            if result.is_none() {
                if let Some(ref automation) = uia {
                    result = try_uia(automation);
                }
            }
            let _ = res_tx.send(LocateResponse {
                seq: req.seq,
                anchor: result,
            });
        }

        drop(uia);
        if should_uninit {
            CoUninitialize();
        }
    }
}

unsafe fn try_msaa(hwnd: HWND) -> Option<CaretAnchor> {
    if hwnd.is_invalid() {
        return None;
    }
    let mut acc_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
    let hr = unsafe {
        AccessibleObjectFromWindow(hwnd, OBJID_CARET.0 as u32, &IAccessible::IID, &mut acc_ptr)
    };
    if hr.is_err() || acc_ptr.is_null() {
        return None;
    }
    let acc: IAccessible = unsafe { IAccessible::from_raw(acc_ptr) };

    let mut left = 0i32;
    let mut top = 0i32;
    let mut width = 0i32;
    let mut height = 0i32;
    // CHILDID_SELF must be VT_I4(0), not VT_EMPTY.
    let child = VARIANT::from(0i32);

    let loc_ok = unsafe { acc.accLocation(&mut left, &mut top, &mut width, &mut height, &child) };
    if loc_ok.is_err() || !is_valid_rect(left, top, width, height) {
        return None;
    }
    Some(CaretAnchor {
        x: left + width,
        y: top,
        height: height.max(16),
        from_cursor: false,
    })
}

unsafe fn try_uia(uia: &IUIAutomation) -> Option<CaretAnchor> {
    let elem = unsafe { uia.GetFocusedElement() }.ok()?;

    // Primary: IUIAutomationTextPattern2::GetCaretRange
    if let Ok(pattern_obj) = unsafe { elem.GetCurrentPattern(UIA_TextPattern2Id) } {
        if let Ok(text_pattern) = pattern_obj.cast::<IUIAutomationTextPattern2>() {
            let mut is_active = windows::core::BOOL::default();
            if let Ok(range) = unsafe { text_pattern.GetCaretRange(&mut is_active) } {
                if is_active.as_bool() {
                    if let Some(anchor) = unsafe { extract_caret_from_range(&range) } {
                        return Some(anchor);
                    }
                }
            }
        }
    }

    // Fallback: IUIAutomationTextPattern::GetSelection (works on many Electron/Chromium/edit controls)
    if let Ok(pattern_obj) = unsafe { elem.GetCurrentPattern(UIA_TextPatternId) } {
        if let Ok(text_pattern) = pattern_obj.cast::<IUIAutomationTextPattern>() {
            if let Ok(ranges) = unsafe { text_pattern.GetSelection() } {
                if unsafe { ranges.Length() }.unwrap_or(0) > 0 {
                    if let Ok(range) = unsafe { ranges.GetElement(0) } {
                        if let Some(anchor) = unsafe { extract_caret_from_range(&range) } {
                            return Some(anchor);
                        }
                    }
                }
            }
        }
    }

    None
}

unsafe fn extract_caret_from_range(range: &IUIAutomationTextRange) -> Option<CaretAnchor> {
    // 1. Direct bounding rectangle (non-degenerate or provider-supplied caret rect).
    if let Some((left, top, width, height)) = unsafe { range_bounding_rect(range) } {
        return Some(CaretAnchor {
            x: left + width,
            y: top,
            height: height.max(16),
            from_cursor: false,
        });
    }

    // 2. Degenerate caret at end-of-line: expand start backward by 1 character and take right edge.
    if let Ok(cloned) = unsafe { range.Clone() } {
        let moved = unsafe {
            cloned.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1)
        };
        if moved.unwrap_or(0) != 0 {
            if let Some((left, top, width, height)) = unsafe { range_bounding_rect(&cloned) } {
                return Some(CaretAnchor {
                    x: left + width,
                    y: top,
                    height: height.max(16),
                    from_cursor: false,
                });
            }
        }
    }

    // 3. Expand to enclosing character unit and take left edge.
    if let Ok(cloned) = unsafe { range.Clone() } {
        if unsafe { cloned.ExpandToEnclosingUnit(TextUnit_Character) }.is_ok() {
            if let Some((left, top, _width, height)) = unsafe { range_bounding_rect(&cloned) } {
                return Some(CaretAnchor {
                    x: left,
                    y: top,
                    height: height.max(16),
                    from_cursor: false,
                });
            }
        }
    }

    None
}

unsafe fn range_bounding_rect(range: &IUIAutomationTextRange) -> Option<(i32, i32, i32, i32)> {
    let sa_ptr: *mut SAFEARRAY = unsafe { range.GetBoundingRectangles() }.ok()?;
    if sa_ptr.is_null() {
        return None;
    }
    let result = unsafe { read_first_rect_from_safearray(sa_ptr) };
    unsafe {
        let _ = SafeArrayDestroy(sa_ptr);
    }
    result
}

unsafe fn read_first_rect_from_safearray(sa_ptr: *const SAFEARRAY) -> Option<(i32, i32, i32, i32)> {
    let lbound = unsafe { SafeArrayGetLBound(sa_ptr, 1) }.ok()?;
    let ubound = unsafe { SafeArrayGetUBound(sa_ptr, 1) }.ok()?;
    if ubound - lbound + 1 < 4 {
        return None;
    }

    let mut data_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
    unsafe { SafeArrayAccessData(sa_ptr, &mut data_ptr) }.ok()?;
    let vals = unsafe { core::slice::from_raw_parts(data_ptr as *const f64, 4) };
    let left = vals[0].round() as i32;
    let top = vals[1].round() as i32;
    let width = vals[2].round() as i32;
    let height = vals[3].round() as i32;
    unsafe {
        let _ = SafeArrayUnaccessData(sa_ptr);
    }

    if !is_valid_rect(left, top, width, height) {
        return None;
    }
    Some((left, top, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(seq: u64, x: i32) -> LocateResponse {
        LocateResponse {
            seq,
            anchor: Some(CaretAnchor {
                x,
                y: 0,
                height: 16,
                from_cursor: false,
            }),
        }
    }

    #[test]
    fn late_answer_to_an_earlier_request_is_discarded() {
        let (tx, rx) = mpsc::channel();
        tx.send(response(1, 111)).unwrap();
        tx.send(response(2, 222)).unwrap();
        let anchor = recv_matching(&rx, 2, Duration::from_millis(50)).unwrap();
        assert_eq!(anchor.x, 222);
    }

    #[test]
    fn only_stale_answers_means_timeout() {
        let (tx, rx) = mpsc::channel();
        tx.send(response(1, 111)).unwrap();
        assert!(recv_matching(&rx, 2, Duration::from_millis(20)).is_none());
    }

    const WORK: RECT = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    // Canvas and padding of the 28.6 x 22 dip pill at 96 DPI.
    const CANVAS: (i32, i32) = (62, 48);
    const PAD: (i32, i32) = (17, 13);

    /// Returns the visible pill's (left, top, right, bottom) for an anchor.
    fn pill_at(x: i32, y: i32, from_cursor: bool, work: RECT) -> (i32, i32, i32, i32) {
        let anchor = CaretAnchor {
            x,
            y,
            height: 18,
            from_cursor,
        };
        let (wx, wy) = place_in_work_area(anchor, work, CANVAS.0, CANVAS.1, PAD.0, PAD.1, 96);
        (
            wx + PAD.0,
            wy + PAD.1,
            wx + CANVAS.0 - PAD.0,
            wy + CANVAS.1 - PAD.1,
        )
    }

    #[test]
    fn pill_sits_right_of_the_anchor_and_centered_on_it() {
        let (left, top, _, bottom) = pill_at(500, 500, false, WORK);
        assert_eq!(left, 508);
        assert_eq!((top + bottom) / 2, 509);
        assert_eq!(pill_at(500, 500, true, WORK).0, 514);
    }

    #[test]
    fn pill_flips_left_near_the_right_edge() {
        let (_, _, right, _) = pill_at(1900, 500, false, WORK);
        assert_eq!(right, 1892);
    }

    #[test]
    fn pill_stays_inside_the_work_area() {
        let second_monitor = RECT {
            left: -1920,
            top: -200,
            right: 0,
            bottom: 840,
        };
        for work in [WORK, second_monitor] {
            for x in [work.left, work.right - 1] {
                for y in [work.top, work.bottom - 1] {
                    let (left, top, right, bottom) = pill_at(x, y, false, work);
                    assert!(left >= work.left && right <= work.right, "x={x} y={y}");
                    assert!(top >= work.top && bottom <= work.bottom, "x={x} y={y}");
                }
            }
        }
    }
}
