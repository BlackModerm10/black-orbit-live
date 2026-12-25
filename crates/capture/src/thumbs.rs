//! Miniaturas en vivo de ventanas para elegir qué capturar, como Alt+Tab: las dibuja el compositor de Windows (DWM)
//! encima de nuestra ventana, sin copiar píxeles ni tocar la ventana de origen (nada se inyecta en el juego).

use std::collections::HashMap;

use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties},
    UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindow},
};

/// Las miniaturas que se ven en un fotograma de la interfaz. Se piden con `show` cada fotograma; `finish` quita las
/// que no se pidieron (la ventana se cerró, el selector se cerró o la tarjeta salió de la vista).
pub struct Thumbs {
    dest: HWND,
    live: HashMap<isize, (isize, bool)>,
}

// el HWND es un número: la interfaz lo usa siempre desde su hilo
unsafe impl Send for Thumbs {}

/// Rectángulo en píxeles de la ventana: izquierda, arriba, derecha, abajo.
pub type Px = [i32; 4];

impl Thumbs {
    /// `dest`: la ventana de la app (su HWND), donde se dibujan.
    pub fn new(dest: isize) -> Self {
        Self { dest: HWND(dest as _), live: HashMap::new() }
    }

    /// Dibuja la ventana `src` encajada en `area` sin deformarla y recortada a `clip`. Devuelve dónde quedó, o
    /// `None` si no se puede (minimizada, cerrada o fuera de la vista).
    pub fn show(&mut self, src: isize, area: Px, clip: Px) -> Option<Px> {
        let hwnd = HWND(src as _);
        let size = unsafe {
            let mut r = RECT::default();
            (IsWindow(Some(hwnd)).as_bool() && !IsIconic(hwnd).as_bool() && GetClientRect(hwnd, &mut r).is_ok()).then_some((r.right - r.left, r.bottom - r.top)).filter(|(w, h)| *w > 0 && *h > 0)
        };
        let Some((sw, sh)) = size else {
            self.hide(src);
            return None;
        };
        let fit = fit(area, (sw, sh));
        let shown = [fit[0].max(clip[0]), fit[1].max(clip[1]), fit[2].min(clip[2]), fit[3].min(clip[3])];
        if shown[2] <= shown[0] || shown[3] <= shown[1] {
            self.hide(src);
            return None;
        }
        // la parte de la ventana de origen que corresponde a lo que se ve
        let (fw, fh) = ((fit[2] - fit[0]) as f32, (fit[3] - fit[1]) as f32);
        let to_src = |v: i32, from: i32, len: f32, total: i32| (((v - from) as f32 / len) * total as f32).round() as i32;
        let source = RECT { left: to_src(shown[0], fit[0], fw, sw), top: to_src(shown[1], fit[1], fh, sh), right: to_src(shown[2], fit[0], fw, sw), bottom: to_src(shown[3], fit[1], fh, sh) };
        let thumb = match self.live.get_mut(&src) {
            Some(t) => {
                t.1 = true;
                t.0
            }
            None => {
                let t = unsafe { DwmRegisterThumbnail(self.dest, hwnd) }.ok()?;
                self.live.insert(src, (t, true));
                t
            }
        };
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY | DWM_TNP_OPACITY,
            rcDestination: RECT { left: shown[0], top: shown[1], right: shown[2], bottom: shown[3] },
            rcSource: source,
            opacity: 255,
            fVisible: true.into(),
            fSourceClientAreaOnly: true.into(),
        };
        unsafe { DwmUpdateThumbnailProperties(thumb, &props) }.ok()?;
        Some(fit)
    }

    fn hide(&mut self, src: isize) {
        if let Some((t, _)) = self.live.remove(&src) {
            let _ = unsafe { DwmUnregisterThumbnail(t) };
        }
    }

    /// Fin del fotograma: se quitan las que no se pidieron en él.
    pub fn finish(&mut self) {
        self.live.retain(|_, (t, used)| {
            let keep = std::mem::replace(used, false);
            if !keep {
                let _ = unsafe { DwmUnregisterThumbnail(*t) };
            }
            keep
        });
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        for (t, _) in self.live.values() {
            let _ = unsafe { DwmUnregisterThumbnail(*t) };
        }
    }
}

/// `size` encajado en `area` sin deformar, centrado.
fn fit(area: Px, (w, h): (i32, i32)) -> Px {
    let (aw, ah) = ((area[2] - area[0]) as f32, (area[3] - area[1]) as f32);
    let s = (aw / w as f32).min(ah / h as f32);
    let (fw, fh) = ((w as f32 * s).round() as i32, (h as f32 * s).round() as i32);
    let (x, y) = (area[0] + (aw as i32 - fw) / 2, area[1] + (ah as i32 - fh) / 2);
    [x, y, x + fw, y + fh]
}

#[cfg(test)]
mod tests {
    #[test]
    fn fits_without_stretching() {
        assert_eq!(super::fit([0, 0, 200, 200], (1920, 1080)), [0, 43, 200, 156]);
        assert_eq!(super::fit([10, 10, 110, 60], (1080, 1920)), [46, 10, 74, 60]);
    }
}
