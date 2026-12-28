//! The question at the first start: may the camera be used? Nothing opens the camera before
//! the user has answered it.

use anyhow::Result;
use dispatch2::run_on_main;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSApplication, NSControlStateValueOn,
};
use objc2_foundation::NSString;

use crate::words::say;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub camera: bool,
    /// Open the program at login.
    pub startup: bool,
}

/// `None`: the user does not want the program at all.
pub fn ask() -> Result<Option<Answer>> {
    Ok(run_on_main(|mtm| {
        let text = |english, russian| NSString::from_str(say(english, russian));
        let a = NSAlert::new(mtm);
        a.setMessageText(&text("Turn your wallpaper into a window", "Обои, в которые можно заглянуть"));
        a.setInformativeText(&text(
            "DepthPaper gives your desktop photo real depth: move your head, and you look around the things in it.\n\n\
             The camera picture is analysed on this Mac and forgotten at once. It is never saved or sent.\n\n\
             The first start downloads the neural networks, 900 MB. Every new photo is prepared once, which takes some minutes.\n\n\
             You can change your choice at any time: click the DepthPaper icon in the menu bar.",
            "DepthPaper придаёт фотографии на рабочем столе настоящую глубину: наклоните голову, и вы заглянете за предметы.\n\n\
             Изображение с камеры анализируется на этом Mac и сразу забывается. Оно не сохраняется и никуда не отправляется.\n\n\
             При первом запуске загружаются нейросети, 900 МБ. Каждая новая фотография готовится один раз, это занимает несколько минут.\n\n\
             Выбор можно изменить в любой момент: щёлкните значок DepthPaper в строке меню.",
        ));
        a.addButtonWithTitle(&text("Follow My Head (Camera)", "Следить за головой (камера)"));
        a.addButtonWithTitle(&text("Follow the Mouse", "Следовать за мышью"));
        a.addButtonWithTitle(&text("Quit", "Выйти"));
        a.setShowsSuppressionButton(true);
        let startup = a.suppressionButton();
        if let Some(b) = &startup {
            b.setTitle(&text("Open DepthPaper at login", "Открывать DepthPaper при входе"));
            b.setState(NSControlStateValueOn);
        }
        NSApplication::sharedApplication(mtm).activate();
        let chosen = a.runModal();
        let camera = chosen == NSAlertFirstButtonReturn;
        (camera || chosen == NSAlertSecondButtonReturn)
            .then(|| Answer { camera, startup: startup.is_some_and(|b| b.state() == NSControlStateValueOn) })
    }))
}
