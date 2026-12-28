#[path = "support/core.rs"]
mod test_core;

use flectar_mail_core::{
    config::Paths,
    models::{Signature, SignatureDefaults},
};

#[tokio::test]
async fn signature_ownership_defaults_sanitization_and_persistence() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::for_tests(temp.path());
    let core = test_core::start(paths.clone()).await.unwrap();
    core.db.write(|conn| {
        conn.execute_batch("INSERT INTO accounts(id,email,provider,auth_kind,username,incoming_host,incoming_port,smtp_host,smtp_port,created_at,mail_protocol,settings_json) VALUES (1,'alice@example.org','generic','password','alice','imap.example.org',993,'smtp.example.org',465,0,'imap','{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}'),(2,'bob@example.org','generic','password','bob','imap.example.org',993,'smtp.example.org',465,0,'imap','{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}')")?;
        Ok(())
    }).await.unwrap();
    let saved = core
        .save_signature(Signature {
            id: String::new(),
            account_id: 1,
            name: " Work ".into(),
            html: "<b>Alice</b><script>alert(1)</script><img src='https://example.org/tracker'>"
                .into(),
        })
        .await
        .unwrap();
    assert_eq!(saved.name, "Work");
    assert!(!saved.html.contains("script"));
    assert!(!saved.html.contains("img"));
    assert!(saved.html.contains("<b>Alice</b>"));
    let defaults = SignatureDefaults {
        new_id: Some(saved.id.clone()),
        reply_id: Some(saved.id.clone()),
    };
    core.set_signature_defaults(1, defaults.clone())
        .await
        .unwrap();
    assert!(core.set_signature_defaults(2, defaults).await.is_err());
    assert!(
        core.save_signature(Signature {
            account_id: 2,
            ..saved.clone()
        })
        .await
        .is_err()
    );
    core.delete_signature(2, saved.id.clone()).await.unwrap();
    assert_eq!(core.get_settings().await.unwrap().signature_list.len(), 1);
    drop(core);
    let core = test_core::start(paths).await.unwrap();
    let settings = core.get_settings().await.unwrap();
    assert_eq!(
        settings.signature_defaults["1"].new_id,
        Some(saved.id.clone())
    );
    assert_eq!(settings.signature_list[0].html, saved.html);
    core.delete_signature(1, saved.id).await.unwrap();
    let settings = core.get_settings().await.unwrap();
    assert!(settings.signature_list.is_empty());
    assert!(settings.signature_defaults["1"].new_id.is_none());
    assert!(settings.signature_defaults["1"].reply_id.is_none());
}
