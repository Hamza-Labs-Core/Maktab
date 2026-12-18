//! Regional login initiation, `me.` external identity disclosure and bilingual errors.

use crate::locale::Locale;
use maktab_protocol::auth::{AuthEnvironment, LoginError, ReturnRoute};
use maktab_protocol::HomeRegion;
use serde::{Deserialize, Serialize};

/// Same-origin login start endpoint on the regional host.
pub const START_PATH: &str = "/auth/start";
/// Header carrying the pre-login synchronizer token.
pub const CSRF_HEADER: &str = "X-CSRF-Token";

/// `POST /auth/start` body. The return route is an allowlisted enum, never a URL, and
/// unknown fields (for example a free-form `return_to`) are rejected.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginStartPayload {
    pub org: String,
    pub return_route: ReturnRoute,
    pub disclosure_acknowledged: bool,
}

/// External identity processing disclosure for default SSO on `me.`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisclosureState {
    NotRequired,
    Required,
    Acknowledged,
}

fn is_org_handle(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Regional login page state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoginPage {
    environment: AuthEnvironment,
    region: HomeRegion,
    org: String,
    return_route: ReturnRoute,
    disclosure: DisclosureState,
}

impl LoginPage {
    /// `None` for malformed organization handles or regions without a registered client.
    pub fn new(
        environment: AuthEnvironment,
        region: HomeRegion,
        org: &str,
        return_route: ReturnRoute,
        external_identity_disclosure: bool,
    ) -> Option<Self> {
        environment.regional_origin(region)?;
        if !is_org_handle(org) {
            return None;
        }
        Some(Self {
            environment,
            region,
            org: org.to_owned(),
            return_route,
            disclosure: if external_identity_disclosure {
                DisclosureState::Required
            } else {
                DisclosureState::NotRequired
            },
        })
    }

    pub fn region(&self) -> HomeRegion {
        self.region
    }

    pub fn disclosure(&self) -> DisclosureState {
        self.disclosure
    }

    pub fn acknowledge_disclosure(&mut self) {
        if self.disclosure == DisclosureState::Required {
            self.disclosure = DisclosureState::Acknowledged;
        }
    }

    pub fn can_start(&self) -> bool {
        self.disclosure != DisclosureState::Required
    }

    /// Exact same-origin form action on the regional host.
    pub fn start_url(&self) -> Option<String> {
        Some(format!(
            "{}{START_PATH}",
            self.environment.regional_origin(self.region)?
        ))
    }

    /// Body for `POST /auth/start`, available only once any disclosure is acknowledged.
    pub fn start_payload(&self) -> Option<LoginStartPayload> {
        if !self.can_start() {
            return None;
        }
        Some(LoginStartPayload {
            org: self.org.clone(),
            return_route: self.return_route,
            disclosure_acknowledged: self.disclosure == DisclosureState::Acknowledged,
        })
    }
}

/// Generic bilingual login messages. Upstream error codes and descriptions are never shown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoginMessage {
    TryAgain,
    StepUpRequired,
    Unavailable,
    SessionEnded,
    ExternalIdentityDisclosure,
}

impl LoginMessage {
    pub const fn text(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::TryAgain, Locale::Ar) => "تعذّر إكمال تسجيل الدخول. يُرجى المحاولة مرة أخرى.",
            (Self::TryAgain, Locale::En) => "Sign-in could not be completed. Please try again.",
            (Self::StepUpRequired, Locale::Ar) => {
                "يتطلب هذا الإجراء تحققًا حديثًا بمفتاح المرور أو بالتحقق متعدد العوامل."
            }
            (Self::StepUpRequired, Locale::En) => {
                "This action needs a recent passkey or multi-factor verification."
            }
            (Self::Unavailable, Locale::Ar) => {
                "تسجيل الدخول غير متاح مؤقتًا. يُرجى المحاولة لاحقًا."
            }
            (Self::Unavailable, Locale::En) => {
                "Sign-in is temporarily unavailable. Please try again later."
            }
            (Self::SessionEnded, Locale::Ar) => "انتهت جلستك. يُرجى تسجيل الدخول مجددًا.",
            (Self::SessionEnded, Locale::En) => "Your session has ended. Please sign in again.",
            (Self::ExternalIdentityDisclosure, Locale::Ar) => {
                "يتم تسجيل الدخول عبر خدمة الهوية من Hamza Labs، وقد تُعالَج بيانات هويتك خارج المملكة العربية السعودية."
            }
            (Self::ExternalIdentityDisclosure, Locale::En) => {
                "Sign-in uses the Hamza Labs identity service. Your identity data may be processed outside Saudi Arabia."
            }
        }
    }
}

/// Map a server login failure to a generic message.
pub const fn login_error_message(error: LoginError) -> LoginMessage {
    match error {
        LoginError::StepUp => LoginMessage::StepUpRequired,
        LoginError::Unavailable => LoginMessage::Unavailable,
        LoginError::InvalidTransaction | LoginError::InvalidIssuer | LoginError::InvalidClaims => {
            LoginMessage::TryAgain
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_me_sso_requires_acknowledged_disclosure() {
        let mut page = LoginPage::new(
            AuthEnvironment::Production,
            HomeRegion::MeKsa,
            "acme",
            ReturnRoute::Drive,
            true,
        )
        .unwrap();
        assert_eq!(page.disclosure(), DisclosureState::Required);
        assert!(!page.can_start());
        assert!(page.start_payload().is_none());
        page.acknowledge_disclosure();
        let payload = page.start_payload().unwrap();
        assert!(payload.disclosure_acknowledged);
        assert_eq!(payload.return_route, ReturnRoute::Drive);
        assert_eq!(
            page.start_url().as_deref(),
            Some("https://me.maktab.hamzalabs.dev/auth/start")
        );
    }

    #[test]
    fn eu_login_needs_no_disclosure_and_rejects_free_form_routes() {
        let page = LoginPage::new(
            AuthEnvironment::Qa,
            HomeRegion::Eu,
            "acme",
            ReturnRoute::Home,
            false,
        )
        .unwrap();
        let payload = page.start_payload().unwrap();
        assert!(!payload.disclosure_acknowledged);
        assert_eq!(
            page.start_url().as_deref(),
            Some("https://eu.maktab.qa.hamzalabs.dev/auth/start")
        );
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["return_route"], "home");
        for body in [
            r#"{"org":"acme","return_route":"https://evil.example","disclosure_acknowledged":false}"#,
            r#"{"org":"acme","return_route":"home","disclosure_acknowledged":false,"return_to":"//evil"}"#,
        ] {
            assert!(serde_json::from_str::<LoginStartPayload>(body).is_err());
        }
        assert!(LoginPage::new(
            AuthEnvironment::Qa,
            HomeRegion::Ae,
            "acme",
            ReturnRoute::Home,
            false
        )
        .is_none());
        assert!(LoginPage::new(
            AuthEnvironment::Qa,
            HomeRegion::Eu,
            "Acme/../x",
            ReturnRoute::Home,
            false
        )
        .is_none());
    }

    #[test]
    fn errors_map_to_generic_bilingual_messages() {
        for error in [
            LoginError::InvalidTransaction,
            LoginError::InvalidIssuer,
            LoginError::InvalidClaims,
            LoginError::StepUp,
            LoginError::Unavailable,
        ] {
            let message = login_error_message(error);
            for locale in [Locale::Ar, Locale::En] {
                let text = message.text(locale);
                assert!(!text.is_empty());
                let lower = text.to_ascii_lowercase();
                for leaked in [
                    "invalid_transaction",
                    "invalid_issuer",
                    "invalid_claims",
                    "step_up",
                    "issuer",
                    "claims",
                    "nonce",
                    "pkce",
                    "jwks",
                    "token",
                    "signature",
                ] {
                    assert!(!lower.contains(leaked), "leaked {leaked} in {text}");
                }
            }
        }
        for error in [
            LoginError::InvalidTransaction,
            LoginError::InvalidIssuer,
            LoginError::InvalidClaims,
        ] {
            assert_eq!(login_error_message(error), LoginMessage::TryAgain);
        }
        assert_eq!(
            login_error_message(LoginError::StepUp),
            LoginMessage::StepUpRequired
        );
        let arabic = LoginMessage::ExternalIdentityDisclosure.text(Locale::Ar);
        assert!(arabic.contains("السعودية"));
        let english = LoginMessage::ExternalIdentityDisclosure.text(Locale::En);
        assert!(english.contains("outside Saudi Arabia"));
    }
}
