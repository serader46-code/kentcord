//! Text fields.
//! Desktop: normal egui TextEdit.
//! Android: egui can't receive non-Latin soft-keyboard input, so we read text straight
//! from Android's own input method (GameActivity's GameTextInput) and draw the field ourselves.
#[allow(unused_imports)]
use egui::{Key, Sense, Vec2};

#[allow(dead_code)]
pub struct FieldStyle {
    pub bg: egui::Color32,
    pub text: egui::Color32,
    pub hint: egui::Color32,
    pub accent: egui::Color32,
}

#[derive(Default)]
pub struct Ime {
    #[allow(dead_code)]
    active: Option<String>,
    #[allow(dead_code)]
    last_change: Option<std::time::Instant>,
}

#[cfg(target_os = "android")]
pub static APP: std::sync::OnceLock<winit::platform::android::activity::AndroidApp> = std::sync::OnceLock::new();

impl Ime {
    /// Draws a single-line field. Returns true when Enter/Send was pressed.
    #[cfg(not(target_os = "android"))]
    pub fn field(&mut self, ui: &mut egui::Ui, id: &str, value: &mut String, hint: &str, password: bool, width: f32, st: &FieldStyle) -> bool {
        let r = egui::Frame::default().fill(st.bg).corner_radius(12.0).inner_margin(egui::Margin::symmetric(12, 9)).show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(value)
                    .id_salt(id)
                    .hint_text(hint)
                    .password(password)
                    .frame(false)
                    .desired_width(width - 24.0),
            )
        });
        let r = r.inner;
        r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
    }

    /// Clears the field after sending (keeps keyboard open on Android).
    #[cfg(not(target_os = "android"))]
    pub fn clear(&mut self, _id: &str) {}

    #[cfg(not(target_os = "android"))]
    pub fn hide(&mut self) {}

    #[cfg(target_os = "android")]
    pub fn field(&mut self, ui: &mut egui::Ui, id: &str, value: &mut String, hint: &str, password: bool, width: f32, st: &FieldStyle) -> bool {
        use winit::platform::android::activity::input::{TextInputState, TextSpan};
        let app = APP.get();
        let active = self.active.as_deref() == Some(id);
        if active {
            if let Some(app) = app {
                let s = app.text_input_state();
                if s.text != *value {
                    *value = s.text;
                    self.last_change = Some(std::time::Instant::now());
                }
            }
            // GameTextInput doesn't wake egui, so poll while typing; go quiet after 15 s without changes.
            let now = std::time::Instant::now();
            if self.last_change.is_none_or(|t| now.duration_since(t).as_secs() < 15) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(110));
            }
        }
        let h = 44.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, h), Sense::click());
        let p = ui.painter();
        p.rect_filled(rect, 14.0, st.bg);
        if active {
            p.rect_stroke(rect, 14.0, egui::Stroke::new(1.5_f32, st.accent), egui::StrokeKind::Inside);
        }
        let shown = if value.is_empty() {
            hint.to_string()
        } else if password {
            "•".repeat(value.chars().count())
        } else {
            value.replace('\n', " ")
        };
        let col = if value.is_empty() { st.hint } else { st.text };
        let galley = p.layout_no_wrap(shown, egui::FontId::proportional(16.0), col);
        let inner = rect.shrink2(Vec2::new(12.0, 0.0));
        // show the end of long text (where the cursor is)
        let x = if galley.size().x > inner.width() { inner.right() - galley.size().x } else { inner.left() };
        let pos = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
        p.with_clip_rect(inner).galley(pos, galley.clone(), col);
        if active {
            let cx = (pos.x + if value.is_empty() { 0.0 } else { galley.size().x } + 1.0).min(inner.right());
            p.line_segment([egui::pos2(cx, rect.top() + 10.0), egui::pos2(cx, rect.bottom() - 10.0)], egui::Stroke::new(1.5_f32, st.accent));
        }
        if resp.clicked() {
            self.active = Some(id.to_string());
            self.last_change = Some(std::time::Instant::now());
            if let Some(app) = app {
                let n = value.encode_utf16().count();
                app.set_text_input_state(TextInputState {
                    text: value.clone(),
                    selection: TextSpan { start: n, end: n },
                    compose_region: None,
                });
                app.show_soft_input(true);
            }
        }
        active && ui.input(|i| i.key_pressed(Key::Enter))
    }

    #[cfg(target_os = "android")]
    pub fn clear(&mut self, id: &str) {
        use winit::platform::android::activity::input::{TextInputState, TextSpan};
        if self.active.as_deref() == Some(id) {
            if let Some(app) = APP.get() {
                app.set_text_input_state(TextInputState { text: String::new(), selection: TextSpan { start: 0, end: 0 }, compose_region: None });
            }
        }
    }

    #[cfg(target_os = "android")]
    pub fn hide(&mut self) {
        if self.active.take().is_some() {
            if let Some(app) = APP.get() {
                app.hide_soft_input(false);
            }
        }
    }
}

/// Ask Android for microphone permission (needed before voice works).
#[cfg(target_os = "android")]
pub fn request_mic_permission() -> bool {
    let res = (|| -> Result<bool, jni::errors::Error> {
        let ctx = ndk_context::android_context();
        let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }?;
        let mut env = vm.attach_current_thread()?;
        let activity = unsafe { jni::objects::JObject::from_raw(ctx.context().cast()) };
        let perm = env.new_string("android.permission.RECORD_AUDIO")?;
        let granted = env
            .call_method(&activity, "checkSelfPermission", "(Ljava/lang/String;)I", &[(&perm).into()])?
            .i()?
            == 0;
        if !granted {
            let arr = env.new_object_array(1, "java/lang/String", &perm)?;
            env.call_method(&activity, "requestPermissions", "([Ljava/lang/String;I)V", &[(&arr).into(), 1.into()])?;
        }
        Ok(granted)
    })();
    // if JNI fails, don't block voice — Android will just refuse the mic
    res.unwrap_or(true)
}

#[cfg(not(target_os = "android"))]
pub fn request_mic_permission() -> bool {
    true
}
