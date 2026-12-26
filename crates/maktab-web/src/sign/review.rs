use maktab_protocol::sign::{
    commands::{Consent, Hash, Locale, State},
    fields::*,
};
use std::fmt::Write;
use uuid::Uuid;
pub struct Signer {
    role: Uuid,
    plan: Vec<Field>,
    answers: Answers,
    locale: Locale,
    head: Hash,
    preview: Option<Consent>,
    agreed: bool,
}
impl Signer {
    pub fn new(role: Uuid, plan: Vec<Field>, locale: Locale, head: Hash) -> Self {
        Self {
            role,
            plan,
            answers: Answers::new(),
            locale,
            head,
            preview: None,
            agreed: false,
        }
    }
    pub fn review(&self) -> Result<Review, Issue> {
        evaluate(&self.plan, self.role, &self.answers, &Answers::new())
    }
    pub fn answer(&mut self, id: Uuid, value: Value) -> Result<(), Issue> {
        if !self.review()?.visible.contains(&id) {
            return Err(Issue::Forbidden);
        }
        let mut answers = self.answers.clone();
        answers.insert(id, value);
        let review = evaluate(&self.plan, self.role, &answers, &Answers::new())?;
        answers.retain(|id, _| review.visible.contains(id));
        self.answers = answers;
        self.invalidate();
        Ok(())
    }
    pub fn clear(&mut self, id: Uuid) -> Result<(), Issue> {
        self.invalidate();
        self.answers.remove(&id);
        let visible = self.review()?.visible;
        self.answers.retain(|id, _| visible.contains(id));
        Ok(())
    }
    pub fn handoff(&mut self) {
        self.invalidate();
        self.answers.clear();
        self.plan.clear();
        self.head = [0; 32];
        self.role = Uuid::nil();
    }
    pub fn answers(&self) -> &Answers {
        &self.answers
    }
    fn invalidate(&mut self) {
        self.preview = None;
        self.agreed = false;
    }
    pub fn language(&mut self, locale: Locale) {
        self.locale = locale;
        self.invalidate();
    }
    pub fn revision(&mut self, head: Hash) {
        if head != self.head {
            self.head = head;
            self.invalidate();
        }
    }
    pub fn next_required(&self) -> Result<Option<Uuid>, Issue> {
        Ok(self
            .review()?
            .missing
            .into_iter()
            .find(|id| self.plan.iter().any(|f| f.id == *id && !f.kind.managed())))
    }
    pub fn show_preview(&mut self, consent: Consent) -> Result<(), Issue> {
        self.invalidate();
        if consent.reviewed != self.head
            || consent.locale != self.locale
            || self.next_required()?.is_some()
        {
            return Err(Issue::Invalid);
        }
        self.preview = Some(consent);
        Ok(())
    }
    pub fn agree(&mut self, checked: bool) {
        self.agreed = checked && self.preview.is_some();
    }
    pub fn authorize(&mut self, online: bool) -> Option<Consent> {
        if !online || !self.agreed {
            self.invalidate();
            return None;
        }
        self.agreed = false;
        self.preview.take()
    }
    fn tr(&self, en: &'static str, ar: &'static str) -> &'static str {
        if self.locale == Locale::Ar {
            ar
        } else {
            en
        }
    }
    pub fn status(&self, state: State) -> &'static str {
        match state {
            State::Completed => self.tr("Completed", "مكتمل"),
            State::Declined => self.tr("Declined", "مرفوض"),
            State::Voided => self.tr("Voided", "ملغى"),
            State::Expired => self.tr("Expired", "منتهي الصلاحية"),
            _ => self.tr("Pending", "قيد الانتظار"),
        }
    }
    /// Native form semantics. Fragment links focus controls in signing order.
    /// The host supplies the scoped document, party and disclosure text.
    pub fn html(&self, parties: &str, terms: &str, error: bool) -> Result<String, Issue> {
        let review = self.review()?;
        let mut out = format!(
            r#"<main lang="{}" dir="{}"><h1>{}</h1><p>{}</p><a href="document" target="_blank" rel="noreferrer">{}</a><section dir="ltr" id="pages"></section>"#,
            self.tr("en", "ar"),
            self.tr("ltr", "rtl"),
            self.tr("Review and sign", "مراجعة وتوقيع"),
            escape(parties),
            self.tr("Read full document", "قراءة المستند كاملاً")
        );
        if error {
            write!(
                out,
                r#"<p role="alert" tabindex="-1" autofocus>{}</p>"#,
                self.tr(
                    "Check the highlighted fields before continuing.",
                    "راجع الحقول المحددة قبل المتابعة."
                )
            )
            .unwrap();
        }
        if let Some(id) = self.next_required()? {
            write!(
                out,
                r##"<a href="#f{id}">{}</a>"##,
                if self.answers.is_empty() {
                    self.tr("Start", "ابدأ")
                } else {
                    self.tr("Next Field", "الحقل التالي")
                }
            )
            .unwrap();
        }
        out.push_str(r#"<form method="post" autocomplete="off">"#);
        if self.preview.is_some() {
            out.push_str("<fieldset disabled>");
        }
        for f in self.plan.iter().filter(|f| review.visible.contains(&f.id)) {
            let id = f.id;
            let label = match f.kind {
                Kind::Signature => self.tr("Type signature", "اكتب توقيعك"),
                Kind::Initials => self.tr("Initials", "الأحرف الأولى"),
                Kind::Stamp => self.tr("Company stamp", "ختم الشركة"),
                Kind::DateSigned => self.tr("Date signed (UTC)", "تاريخ التوقيع (UTC)"),
                Kind::FullName => self.tr("Full name", "الاسم الكامل"),
                Kind::Title => self.tr("Title", "المسمى الوظيفي"),
                Kind::Text { .. } => self.tr("Text", "نص"),
                Kind::Checkbox => self.tr("Confirm", "تأكيد"),
                Kind::Radio(_) | Kind::Dropdown(_) => self.tr("Choose one", "اختر خياراً"),
                Kind::Amount => self.tr("Amount", "المبلغ"),
                Kind::Sum(..) => self.tr("Total", "المجموع"),
                Kind::Attachment => self.tr("Attachment", "مرفق"),
                Kind::Payment { .. } => self.tr("Payment", "الدفع"),
            };
            let required = if review.required.contains(&id) {
                "required"
            } else {
                ""
            };
            let value = review.values.get(&id);
            write!(out, r#"<label for="f{id}">{label}</label>"#).unwrap();
            match &f.kind {
                Kind::Dropdown(options) | Kind::Radio(options) => {
                    write!(
                        out,
                        r#"<select id="f{id}" name="{id}" {required}><option value=""></option>"#
                    )
                    .unwrap();
                    for (n, opt) in options.iter().enumerate() {
                        let selected = if value == Some(&Value::Choice(*opt)) {
                            "selected"
                        } else {
                            ""
                        };
                        write!(
                            out,
                            r#"<option value="{opt}" {selected}>{} {}</option>"#,
                            self.tr("Option", "خيار"),
                            n + 1
                        )
                        .unwrap();
                    }
                    out.push_str("</select>");
                }
                Kind::Checkbox => {
                    let checked = if value == Some(&Value::Checked(true)) {
                        "checked"
                    } else {
                        ""
                    };
                    write!(
                        out,
                        r#"<input id="f{id}" name="{id}" type="checkbox" {required} {checked}>"#
                    )
                    .unwrap();
                }
                k if k.managed() => {
                    write!(out, r#"<output id="f{id}">{}</output>"#, display(value)).unwrap()
                }
                _ => write!(
                    out,
                    r#"<input dir="auto" id="f{id}" name="{id}" value="{}" {required}>"#,
                    display(value)
                )
                .unwrap(),
            }
        }
        if self.preview.is_some() {
            out.push_str("</fieldset>");
        }
        write!(out, "<p>{}</p>", escape(terms)).unwrap();
        if self.preview.is_some() {
            write!(out,r#"<a href="preview">{}</a><label><input type="checkbox" name="agree" required>{}</label><button name="action" value="authorize">{}</button>"#,self.tr("Final preview","المعاينة النهائية"),self.tr("I agree to these terms and consent to sign electronically.","أوافق على هذه الشروط وعلى التوقيع إلكترونياً."),self.tr("Sign and submit","توقيع وإرسال")).unwrap();
        } else {
            write!(
                out,
                r#"<button name="action" value="preview">{}</button>"#,
                self.tr("Review final preview", "مراجعة المعاينة النهائية")
            )
            .unwrap();
        }
        write!(out,r#"</form><form method="post"><label><input type="checkbox" required name="confirm">{}</label><button name="action" value="decline">{}</button></form></main>"#,self.tr("Confirm refusal","تأكيد الرفض"),self.tr("Decline","رفض")).unwrap();
        Ok(out)
    }
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn display(v: Option<&Value>) -> String {
    match v {
        Some(Value::Text(s)) => escape(s),
        Some(Value::Minor(n)) => n.to_string(),
        _ => String::new(),
    }
}
