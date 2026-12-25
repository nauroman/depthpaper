//! The question at the first start: may the camera be used? Nothing opens the camera before
//! the user has answered it.

use windows::Win32::Foundation::{HWND, LPARAM, S_OK, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
use windows::core::{BOOL, HRESULT, HSTRING, PCWSTR, w};

use crate::words::say;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub camera: bool,
    /// Open the program at sign-in.
    pub startup: bool,
}

const CAMERA: i32 = 101;
const MOUSE: i32 = 102;

/// `None`: the user closed the window without choosing.
pub fn ask() -> windows::core::Result<Option<Answer>> {
    unsafe extern "system" fn front(h: HWND, what: u32, _: WPARAM, _: LPARAM, _: isize) -> HRESULT {
        if what as i32 == TDN_CREATED.0 {
            unsafe {
                let _ = SetForegroundWindow(h);
            }
        }
        S_OK
    }
    let head = HSTRING::from(say("Turn your wallpaper into a window", "Обои, в которые можно заглянуть"));
    let text = HSTRING::from(say(
        "DepthPaper gives your desktop photo real depth: move your head, and you look around the \
         things in it. It prepares every new photo once, which takes about a minute or longer.",
        "DepthPaper придаёт фотографии на рабочем столе настоящую глубину: наклоните голову, и вы \
         заглянете за предметы. Каждая новая фотография готовится один раз, это занимает около \
         минуты или дольше.",
    ));
    let camera = HSTRING::from(say(
        "Follow my head with the camera\nThe picture is analysed on this PC and forgotten at once. It is never saved or sent. Windows will ask for your permission too.",
        "Следить за головой через камеру\nИзображение анализируется на этом компьютере и сразу забывается. Оно не сохраняется и никуда не отправляется. Windows тоже спросит разрешение.",
    ));
    let mouse = HSTRING::from(say(
        "Follow the mouse pointer\nThe camera stays off.",
        "Следовать за указателем мыши\nКамера остаётся выключенной.",
    ));
    let startup = HSTRING::from(say("Open DepthPaper when I sign in", "Открывать DepthPaper при входе в Windows"));
    let foot = HSTRING::from(say(
        "You can change both at any time: click the DepthPaper icon near the clock.",
        "И то и другое можно изменить в любой момент: щёлкните значок DepthPaper возле часов.",
    ));
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: CAMERA, pszButtonText: PCWSTR(camera.as_ptr()) },
        TASKDIALOG_BUTTON { nButtonID: MOUSE, pszButtonText: PCWSTR(mouse.as_ptr()) },
    ];
    let (mut chosen, mut ticked) = (0, BOOL(0));
    unsafe {
        let mut c = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            hInstance: GetModuleHandleW(None)?.into(),
            dwFlags: TDF_USE_COMMAND_LINKS | TDF_ALLOW_DIALOG_CANCELLATION | TDF_VERIFICATION_FLAG_CHECKED,
            pszWindowTitle: w!("DepthPaper"),
            pszMainInstruction: PCWSTR(head.as_ptr()),
            pszContent: PCWSTR(text.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: CAMERA,
            pszVerificationText: PCWSTR(startup.as_ptr()),
            pszFooter: PCWSTR(foot.as_ptr()),
            pfCallback: Some(front),
            cxWidth: 260,
            ..Default::default()
        };
        // The program's own icon, resource 1.
        c.Anonymous1.pszMainIcon = PCWSTR(1 as *const u16);
        TaskDialogIndirect(&c, Some(&mut chosen), None, Some(&mut ticked))?;
    }
    Ok(match chosen {
        CAMERA | MOUSE => Some(Answer { camera: chosen == CAMERA, startup: ticked.as_bool() }),
        _ => None,
    })
}
