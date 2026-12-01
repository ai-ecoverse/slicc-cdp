use cdp_client::protected::{Opener, Protected};

#[test]
fn shared_domain_premise_matches_the_zone_and_leaves_the_apex_ordinary() {
    let vectors = slicc_browsers::protected::vectors();
    let origins: Vec<&str> = vectors.origins.iter().map(String::as_str).collect();
    let guard = Protected::new(&origins);
    let cases: Vec<_> = vectors
        .urls
        .iter()
        .filter(|item| item.url.ends_with("/cdp-premise"))
        .collect();
    assert_eq!(cases.len(), 12);
    assert_eq!(cases.iter().filter(|item| !item.protected).count(), 2);
    for item in cases {
        assert_eq!(guard.url(&item.url), item.protected, "{}", item.url);
        assert_eq!(guard.target(&item.url, false, Opener::None), item.protected, "{}", item.url);
        let apex = url::Url::parse(&item.url).unwrap().host_str() == Some("sliccy.ai");
        assert_eq!(item.protected, !apex, "{}", item.url);
    }
}
