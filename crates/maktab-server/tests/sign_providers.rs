use maktab_server::sign::{envelopes::HomeRegion::*, providers::*};

#[test]
fn service_matrix_has_no_cross_plane_fallback() {
    use Service::*;
    for (service, regions) in [
        (GlobalSign, vec![Eu, Us]),
        (ESigner, vec![Eu, Us]),
        (Qtsp, vec![Eu]),
        (SaudiSeal, vec![MeKsa]),
        (Dga, vec![MeKsa]),
        (Ibram, vec![MeKsa]),
        (UaePass, vec![Ae]),
    ] {
        for region in [MeKsa, Ae, Eu, Us] {
            for subject in [Subject::Individual, Subject::Organization] {
                let allowed = regions.contains(&region)
                    && match service {
                        GlobalSign | ESigner => true,
                        SaudiSeal => subject == Subject::Organization,
                        _ => subject == Subject::Individual,
                    };
                assert_eq!(service.supports(region, subject), allowed);
            }
        }
    }
}

#[test]
fn acceptance_is_distinct_from_personal_issuance() {
    assert_eq!(
        Service::SaudiSeal.label(Subject::Organization).1,
        "قبول إلكتروني"
    );
    for service in [
        Service::Dga,
        Service::Ibram,
        Service::UaePass,
        Service::Qtsp,
    ] {
        assert_eq!(
            service.label(Subject::Individual),
            ("Individual signature", "توقيع شخصي")
        );
    }
    assert_eq!(
        Service::GlobalSign.label(Subject::Organization).0,
        "Organization seal"
    );
}
