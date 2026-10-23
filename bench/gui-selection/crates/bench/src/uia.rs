//! Native UI Automation (`IUIAutomation`), the interface screen readers use. The managed
//! System.Windows.Automation client reports ComCtl32 v6 controls as plain panes, so it is not used.

use serde::Serialize;
use windows::Win32::{
    Foundation::HWND,
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    },
    UI::Accessibility::{
        CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_ButtonControlTypeId,
        UIA_CheckBoxControlTypeId, UIA_EditControlTypeId, UIA_ProgressBarControlTypeId,
        UIA_RadioButtonControlTypeId, UIA_TextControlTypeId,
    },
};

#[derive(Serialize)]
pub struct Element {
    #[serde(rename = "type")]
    kind: &'static str,
    name: String,
    focusable: bool,
}

pub fn elements(hwnd: HWND) -> Vec<Element> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(automation) =
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        else {
            return Vec::new();
        };
        let (Ok(root), Ok(condition)) = (
            automation.ElementFromHandle(hwnd),
            automation.CreateTrueCondition(),
        ) else {
            return Vec::new();
        };
        let Ok(all) = root.FindAll(TreeScope_Descendants, &condition) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for i in 0..all.Length().unwrap_or(0) {
            let Ok(element) = all.GetElement(i) else {
                continue;
            };
            let kind = match element.CurrentControlType() {
                Ok(t) if t == UIA_ButtonControlTypeId => "Button",
                Ok(t) if t == UIA_EditControlTypeId => "Edit",
                Ok(t) if t == UIA_CheckBoxControlTypeId => "CheckBox",
                Ok(t) if t == UIA_RadioButtonControlTypeId => "RadioButton",
                Ok(t) if t == UIA_ProgressBarControlTypeId => "ProgressBar",
                Ok(t) if t == UIA_TextControlTypeId => "Text",
                _ => continue,
            };
            out.push(Element {
                kind,
                name: element
                    .CurrentName()
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
                focusable: element
                    .CurrentIsKeyboardFocusable()
                    .is_ok_and(|f| f.as_bool()),
            });
        }
        out
    }
}
