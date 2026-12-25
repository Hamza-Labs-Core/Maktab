//! Bilingual EN/AR region picker & exact-host route inventory golden tests (`S03-01`).

use maktab_protocol::HomeRegion;
use maktab_web::locale::{Direction, Locale};
use maktab_web::region_picker::{
    region_picker_entries, EDGE_ROUTE_INVENTORY, PICKER_LINK_REL, PICKER_REFERRER_POLICY,
    STATIC_SHELL_HOST,
};

#[test]
fn route_inventory_pins_three_hosts_and_forbids_me_r2_traffic() {
    assert_eq!(EDGE_ROUTE_INVENTORY.shell_host, "app.maktab.hamzalabs.dev");
    assert_eq!(STATIC_SHELL_HOST, "app.maktab.hamzalabs.dev");
    assert_eq!(
        EDGE_ROUTE_INVENTORY.blob_hosts,
        [
            "blobs.eu.maktab.hamzalabs.dev",
            "blobs.us.maktab.hamzalabs.dev",
        ]
    );
    assert_eq!(
        EDGE_ROUTE_INVENTORY.active_regional_origins,
        [
            "https://me.maktab.hamzalabs.dev",
            "https://eu.maktab.hamzalabs.dev",
            "https://us.maktab.hamzalabs.dev",
        ]
    );
    assert_eq!(EDGE_ROUTE_INVENTORY.disabled_regions, [HomeRegion::Ae]);
    for host in EDGE_ROUTE_INVENTORY.blob_hosts {
        assert!(!host.contains("me."), "ME must never have an R2 blob route");
        assert!(!host.contains("ae."), "AE must never have an R2 blob route");
    }
}

#[test]
fn bilingual_picker_golden_enforces_direct_links_disabled_ae_and_zero_query_state() {
    for (locale, expected_dir, expected_labels) in [
        (
            Locale::Ar,
            Direction::Rtl,
            ["السعودية", "أوروبا", "الولايات المتحدة", "الإمارات"],
        ),
        (
            Locale::En,
            Direction::Ltr,
            ["Saudi Arabia", "Europe", "United States", "UAE"],
        ),
    ] {
        let entries = region_picker_entries(locale);
        assert_eq!(entries.len(), 4);

        for (entry, expected_label) in entries.iter().zip(expected_labels) {
            assert_eq!(entry.direction, expected_dir);
            assert_eq!(entry.label, expected_label);
            assert_eq!(entry.rel, PICKER_LINK_REL);
            assert_eq!(entry.referrer_policy, PICKER_REFERRER_POLICY);
            assert!(entry.aria_label.contains(expected_label));
            assert!(entry.aria_label.contains(entry.host));

            if entry.region == HomeRegion::Ae {
                assert!(entry.disabled);
                assert_eq!(entry.href, None);
                assert_eq!(entry.r2_blob_host, None);
            } else {
                assert!(!entry.disabled);
                let href = entry.href.expect("active region must link directly");
                assert_eq!(href, format!("https://{}", entry.host));
                assert!(!href.contains('?'));
                assert!(!href.contains('#'));
            }

            match entry.region {
                HomeRegion::MeKsa | HomeRegion::Ae => assert_eq!(entry.r2_blob_host, None),
                HomeRegion::Eu => {
                    assert_eq!(entry.r2_blob_host, Some("blobs.eu.maktab.hamzalabs.dev"))
                }
                HomeRegion::Us => {
                    assert_eq!(entry.r2_blob_host, Some("blobs.us.maktab.hamzalabs.dev"))
                }
            }
        }
    }
}
