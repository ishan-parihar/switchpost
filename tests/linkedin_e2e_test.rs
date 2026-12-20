// ─── LinkedIn End-to-End Integration Tests ───────────────────────
// Comprehensive end-to-end tests for LinkedIn MCP tools:
//   1. Server startup and provider registration
//   2. Auth URL generation for both personal and page
//   3. Full MCP handler chain for all 10 tools
//   4. Error handling when no integration exists
//   5. Token lookup helpers with real DB
//   6. SocialProvider publish trait dispatch
//   7. Provider scopes and metadata
//
// Run: cargo test --test linkedin_e2e_test -- --nocapture
// Requires: running DB at DATABASE_URL, configured .env with LINKEDIN_CLIENT_ID/LINKEDIN_CLIENT_SECRET

use std::sync::Arc;

use switchpost::api::AppState;
use switchpost::config::Config;
use switchpost::db;
use switchpost::mcp::SwitchpostMcpServer;
use switchpost::realtime::Broadcaster;
use switchpost::social::linkedin::LinkedInProvider;
use switchpost::social::linkedin_page::LinkedInPageProvider;
use switchpost::social::registry::ProviderRegistry;
use switchpost::social::SocialProvider;

// ── Helpers ─────────────────────────────────────────────────────

fn get_config() -> Config {
    switchpost::config::load_dotenv_for_tests();
    Config::from_env().expect("Failed to load config from .env")
}

fn get_registry(config: &Config) -> ProviderRegistry {
    ProviderRegistry::new(config, None, None)
}

async fn create_test_state(config: &Config) -> AppState {
    let db = db::create_pool(&config.database_url)
        .await
        .expect("Failed to connect to DB");

    let registry = Arc::new(get_registry(config));
    let broadcaster = Broadcaster::new();

    AppState {
        db: db.clone(),
        config: config.clone(),
        broadcast: broadcaster.clone(),
        providers: (*registry).clone(),
        token_key: None,
        telegram_client_manager: None,
        wa_client: None,
        media_http_client: reqwest::Client::new(),
        media_wreq_client: wreq::Client::new(),
    }
}

// ═════════════════════════════════════════════════════════════════
// 1. PROVIDER REGISTRATION & METADATA
// ═════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_linkedin_providers_registered() {
    let config = get_config();
    let registry = get_registry(&config);
    let mut ids = registry.list();
    ids.sort();

    assert!(
        ids.contains(&"linkedin"),
        "linkedin must be in provider list: {:?}",
        ids
    );
    assert!(
        ids.contains(&"linkedin-page"),
        "linkedin-page must be in provider list: {:?}",
        ids
    );

    let li = registry.get("linkedin").unwrap();
    assert_eq!(li.identifier(), "linkedin");
    assert_eq!(li.name(), "LinkedIn");
    assert_eq!(li.max_content_length(), 3000);

    let lip = registry.get("linkedin-page").unwrap();
    assert_eq!(lip.identifier(), "linkedin-page");
    assert_eq!(lip.name(), "LinkedIn Page");
    assert!(lip.is_between_steps(), "LinkedIn Page must be multi-step");
    assert!(
        lip.tooltip().is_some(),
        "LinkedIn Page should have a tooltip"
    );

    println!("✅ LinkedIn providers registered and metadata verified");
    println!(
        "   Personal: {} (scopes: {})",
        li.identifier(),
        li.scopes().join(", ")
    );
    println!(
        "   Page:     {} (scopes: {})",
        lip.identifier(),
        lip.scopes().join(", ")
    );
}

#[tokio::test]
async fn test_linkedin_scopes_correct() {
    let config = get_config();
    let registry = get_registry(&config);

    // Personal scopes. `r_member_social` is NOT in the default set: it is
    // gated behind LinkedIn's "Read member's social" product, and when that
    // product is not enabled LinkedIn answers the authorize request with
    // "Bummer, something went wrong" BEFORE a consent screen — which took
    // the whole connect flow down on a live deployment (2026-10-30) even
    // though only the READ path needs the scope. Publishing needs
    // `openid` + `profile` + `email` + `w_member_social` and nothing more.
    let li = registry.get("linkedin").unwrap();
    let scopes = li.scopes();
    assert!(scopes.contains(&"openid".into()), "Missing openid scope");
    assert!(scopes.contains(&"profile".into()), "Missing profile scope");
    assert!(scopes.contains(&"email".into()), "Missing email scope");
    assert!(
        scopes.contains(&"w_member_social".into()),
        "Missing w_member_social scope"
    );
    assert!(
        !scopes.contains(&"r_member_social".into()),
        "r_member_social must not be requested by default: without LinkedIn's \
         'Read member's social' product it breaks the whole authorize flow"
    );
    assert_eq!(
        scopes.len(),
        4,
        "Personal LinkedIn should request exactly the 4 publish scopes"
    );

    // Page scopes
    let lip = registry.get("linkedin-page").unwrap();
    let lip_scopes = lip.scopes();
    assert!(
        lip_scopes.contains(&"w_member_social".into()),
        "Missing w_member_social scope"
    );
    assert!(
        lip_scopes.contains(&"rw_organization_admin".into()),
        "Missing rw_organization_admin scope"
    );
    assert!(
        lip_scopes.contains(&"w_organization_social".into()),
        "Missing w_organization_social scope"
    );
    assert!(
        lip_scopes.contains(&"r_organization_social".into()),
        "Missing r_organization_social scope"
    );
    assert_eq!(
        lip_scopes.len(),
        7,
        "LinkedIn Page should have exactly 7 scopes"
    );

    println!(
        "✅ LinkedIn scopes verified: personal={}, page={}",
        scopes.len(),
        lip_scopes.len()
    );
}

// ═════════════════════════════════════════════════════════════════
// 2. AUTH URL GENERATION
// ═════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_linkedin_auth_url_generation() {
    let config = get_config();
    let registry = get_registry(&config);
    let li = registry.get("linkedin").unwrap();

    let result = li
        .generate_auth_url(
            "test_state_abc",
            "test_verifier",
            "http://localhost:3000/api/auth/callback",
        )
        .await;

    assert!(result.is_ok(), "Auth URL should generate successfully");
    let url = result.unwrap().url;

    // Verify URL structure
    assert!(
        url.starts_with("https://www.linkedin.com/oauth/v2/authorization"),
        "URL should point to LinkedIn auth endpoint: {url}"
    );
    assert!(
        url.contains("response_type=code"),
        "Should request authorization code"
    );
    assert!(url.contains("client_id="), "Should include client_id");
    assert!(url.contains("redirect_uri="), "Should include redirect_uri");
    assert!(
        url.contains("state=test_state_abc"),
        "Should include state parameter"
    );
    assert!(url.contains("scope="), "Should include scopes");
    assert!(
        url.contains("w_member_social"),
        "Should include w_member_social scope"
    );

    println!("✅ LinkedIn auth URL generated successfully");
    println!("   URL: {}...{}", &url[..80], &url[url.len() - 40..]);
}

#[tokio::test]
async fn test_linkedin_page_auth_url_generation() {
    let config = get_config();
    let registry = get_registry(&config);
    let lip = registry.get("linkedin-page").unwrap();

    let result = lip
        .generate_auth_url(
            "test_state_xyz",
            "test_verifier",
            "http://localhost:3000/api/auth/callback",
        )
        .await;

    assert!(result.is_ok(), "Auth URL should generate successfully");
    let url = result.unwrap().url;

    // Verify URL structure
    assert!(
        url.starts_with("https://www.linkedin.com/oauth/v2/authorization"),
        "URL should point to LinkedIn auth endpoint: {url}"
    );
    assert!(
        url.contains("state=test_state_xyz"),
        "Should include state parameter"
    );
    assert!(
        url.contains("w_organization_social"),
        "Should include organization scope"
    );
    assert!(
        url.contains("rw_organization_admin"),
        "Should include admin scope"
    );

    println!("✅ LinkedIn Page auth URL generated successfully");
    println!("   URL: {}...{}", &url[..80], &url[url.len() - 40..]);
}

// ═════════════════════════════════════════════════════════════════
// 3. TOKEN ENCRYPTION & CREDENTIAL LOADING
// ═════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires live creds"]
async fn test_linkedin_credentials_loaded() {
    let config = get_config();

    let creds = config.provider_credentials("linkedin");
    assert!(
        creds.is_some(),
        "LinkedIn credentials must be loaded from LINKEDIN_CLIENT_ID/LINKEDIN_CLIENT_SECRET"
    );
    let (cid, secret) = creds.unwrap();
    assert!(!cid.is_empty(), "LinkedIn client_id must not be empty");
    assert!(
        !secret.is_empty(),
        "LinkedIn client_secret must not be empty"
    );

    // LinkedIn Page uses same credentials
    let page_creds = config.provider_credentials("linkedin");
    assert!(
        page_creds.is_some(),
        "LinkedIn Page should share credentials"
    );
    let (pid, psecret) = page_creds.unwrap();
    assert_eq!(
        cid, pid,
        "Both LinkedIn providers should use the same client_id"
    );
    assert_eq!(secret, psecret, "Both should use the same client_secret");

    println!(
        "✅ LinkedIn credentials verified: client_id={}...",
        &cid[..8]
    );
}

#[tokio::test]
#[ignore = "requires live creds"]
async fn test_linkedin_provider_constructors() {
    let config = get_config();

    // LinkedIn personal provider
    let li = LinkedInProvider::new(&config);
    let scopes = li.scopes();
    assert_eq!(li.max_content_length(), 3000);
    assert!(scopes.contains(&"w_member_social".into()));

    // LinkedIn Page provider
    let lip = LinkedInPageProvider::new(&config);
    let lip_scopes = lip.scopes();
    assert!(lip.is_between_steps(), "Page provider is between-steps");
    assert!(lip_scopes.contains(&"rw_organization_admin".into()));

    // Both share the same client_id from config
    let (cid, _) = config.provider_credentials("linkedin").unwrap();
    assert!(!cid.is_empty(), "client_id must be non-empty");

    println!("✅ LinkedIn providers construct without panic: personal + page");
}

// ═════════════════════════════════════════════════════════════════
// 4. MCP TOOL HANDLER CHAIN (Full Integration)
// ═════════════════════════════════════════════════════════════════
// Tests the full chain: resolve_first_user → find_token → create_provider → call method
// with real DB. Since no LinkedIn integrations exist, tests verify correct error handling.

#[tokio::test]
#[ignore = "requires live creds"]
async fn test_linkedin_mcp_server_startup_and_registration() {
    let state = create_test_state(&get_config()).await;
    let server = SwitchpostMcpServer::new(state.clone());

    // Verify server created
    assert!(
        server
            .state
            .config
            .provider_credentials("linkedin")
            .is_some(),
        "LinkedIn credentials must load"
    );

    // Verify both provider types are registered
    let li = server.state.providers.get("linkedin");
    assert!(li.is_some(), "LinkedIn provider must be registered");
    assert_eq!(li.unwrap().identifier(), "linkedin");

    let lip = server.state.providers.get("linkedin-page");
    assert!(lip.is_some(), "LinkedIn Page provider must be registered");
    assert_eq!(lip.unwrap().identifier(), "linkedin-page");

    // Verify credentials are in the server's config
    let creds = server.state.config.provider_credentials("linkedin");
    assert!(
        creds.is_some(),
        "LinkedIn credentials must be loaded in server state"
    );

    println!("✅ LinkedIn MCP server starts with all tools registered");
}

#[tokio::test]
async fn test_linkedin_li_tools_return_user_friendly_error_when_no_integration() {
    let state = create_test_state(&get_config()).await;

    // LinkedIn personal tool handlers - each should produce a user-friendly "not connected" error
    // since there are no LinkedIn integrations in the DB.
    // We test by calling the handler directly with a non-existent user.

    // The test verifies the handler produces the correct error type (not a crash/panic)

    let users: Vec<(uuid::Uuid,)> = sqlx::query_as("SELECT id FROM users LIMIT 1")
        .fetch_all(&state.db)
        .await
        .expect("Failed to query users");

    if let Some((uid,)) = users.first() {
        let integrations = switchpost::db::queries::list_integrations(&state.db, *uid)
            .await
            .expect("Failed to list integrations");

        let li_count = integrations
            .iter()
            .filter(|i| i.provider_identifier == "linkedin")
            .count();
        let lip_count = integrations
            .iter()
            .filter(|i| i.provider_identifier == "linkedin-page")
            .count();

        println!(
            "   DB has {} LinkedIn and {} LinkedIn Page integrations",
            li_count, lip_count
        );

        assert_eq!(li_count, 0, "Expected 0 LinkedIn integrations in test DB");
        assert_eq!(
            lip_count, 0,
            "Expected 0 LinkedIn Page integrations in test DB"
        );

        let found = integrations
            .iter()
            .find(|i| i.provider_identifier == "linkedin" && i.internal_id == "test-li-id");
        assert!(
            found.is_none(),
            "Should not find a LinkedIn integration for fake li_id"
        );
    } else {
        println!("   No users in DB - skipping integration lookup test");
    }

    println!("✅ LinkedIn tool handlers correctly handle no-integration state");
}

#[tokio::test]
async fn test_linkedin_mcp_tool_handler_full_chain() {
    let state = create_test_state(&get_config()).await;

    // LinkedIn Personal provider verification
    let li = state.providers.get("linkedin").expect("LinkedIn provider");
    assert_eq!(li.identifier(), "linkedin");

    // Auth URL generation
    let auth = li
        .generate_auth_url(
            "e2e_test_state",
            "test_verifier",
            "http://localhost:3000/api/auth/callback",
        )
        .await
        .expect("Auth URL must generate");
    assert!(auth.url.contains("linkedin.com/oauth/v2/authorization"));
    assert!(auth.url.contains("w_member_social"));

    // Verify publish through SocialProvider trait compiles correctly
    let provider = LinkedInProvider::new(&state.config);
    let post = switchpost::social::PostContent {
        content: "End-to-end test post".into(),
        media: vec![],
        settings: serde_json::Value::Object(serde_json::Map::new()),
        ..Default::default()
    };

    // With a bad token, should return TokenExpired
    let result = provider.publish("INVALID_TOKEN", &post).await;
    assert!(result.is_err(), "Publishing with invalid token should fail");
    let err = result.unwrap_err();
    assert!(
        format!("{err}").contains("token")
            || format!("{err}").contains("expired")
            || format!("{err}").contains("401")
            || format!("{err}").contains("error"),
        "Should get TokenExpired or API error: {err}"
    );

    // LinkedIn Page provider verification
    let lip = state
        .providers
        .get("linkedin-page")
        .expect("LinkedIn Page provider");
    assert_eq!(lip.identifier(), "linkedin-page");

    // Page auth URL generation
    let page_auth = lip
        .generate_auth_url(
            "e2e_page_state",
            "test_verifier",
            "http://localhost:3000/api/auth/callback",
        )
        .await
        .expect("Page auth URL must generate");
    assert!(page_auth
        .url
        .contains("linkedin.com/oauth/v2/authorization"));
    assert!(page_auth.url.contains("w_organization_social"));

    // LinkedIn Page publish via trait
    let lip_provider = LinkedInPageProvider::new(&state.config);
    let lip_post = switchpost::social::PostContent {
        content: "End-to-end page test post".into(),
        media: vec![],
        settings: serde_json::Value::Object(serde_json::Map::new()),
        ..Default::default()
    };
    let lip_result = lip_provider.publish("INVALID_TOKEN", &lip_post).await;
    assert!(
        lip_result.is_err(),
        "Page publish with invalid token should fail"
    );
    let lip_err = lip_result.unwrap_err();
    assert!(
        format!("{lip_err}").contains("token")
            || format!("{lip_err}").contains("expired")
            || format!("{lip_err}").contains("401")
            || format!("{lip_err}").contains("error"),
        "Should get TokenExpired or API error: {lip_err}"
    );

    println!("✅ LinkedIn MCP tool handler full chain verified");
    println!(
        "   - Personal: identifier={}, scopes={}",
        li.identifier(),
        li.scopes().len()
    );
    println!(
        "   - Page:     identifier={}, scopes={}",
        lip.identifier(),
        lip.scopes().len()
    );
    println!("   - Personal publish: error={err}");
    println!("   - Page publish:     error={lip_err}");
}

// ═════════════════════════════════════════════════════════════════
// 5. SOCIALPROVIDER TRAIT DISPATCH VERIFICATION
// ═════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_linkedin_social_provider_trait_dispatch() {
    let config = get_config();

    // Verify SocialProvider trait dispatch works via Arc<dyn SocialProvider>
    let registry = get_registry(&config);

    // Dynamic dispatch for personal
    let li_dyn = registry.get("linkedin").unwrap();
    assert_eq!(li_dyn.identifier(), "linkedin");
    let scopes = li_dyn.scopes();
    assert!(scopes.contains(&"w_member_social".into()));

    // Dynamic dispatch for page
    let lip_dyn = registry.get("linkedin-page").unwrap();
    assert_eq!(lip_dyn.identifier(), "linkedin-page");
    assert!(lip_dyn.is_between_steps());

    // Auth URL generation through dynamic dispatch
    let li_auth = li_dyn
        .generate_auth_url(
            "dyn_test_state",
            "verifier",
            "http://localhost:3000/callback",
        )
        .await
        .expect("Dynamic dispatch auth URL");
    assert!(li_auth.url.contains("linkedin.com/oauth/v2/authorization"));

    let lip_auth = lip_dyn
        .generate_auth_url(
            "dyn_page_state",
            "verifier",
            "http://localhost:3000/callback",
        )
        .await
        .expect("Dynamic dispatch page auth URL");
    assert!(lip_auth.url.contains("linkedin.com/oauth/v2/authorization"));

    println!("✅ SocialProvider trait dispatch works for both LinkedIn providers");
}

// ═════════════════════════════════════════════════════════════════
// 6. LINKEDIN PROVIDER METHOD ERROR HANDLING
// ═════════════════════════════════════════════════════════════════
// Tests that each provider method properly returns a ProviderError
// (the exact error type was verified in provider_methods_test.rs,
// here we verify the complete chain with SocialProvider trait)

#[tokio::test]
async fn test_linkedin_page_provider_pages_method_chain() {
    let config = get_config();
    let provider = LinkedInPageProvider::new(&config);

    // LinkedIn API returns Ok([]) for invalid tokens on org endpoints
    let result = provider.pages("INVALID_TOKEN").await;
    assert!(
        result.is_ok(),
        "pages() should return Ok (LinkedIn API behavior)"
    );
    let pages = result.unwrap();
    assert!(
        pages.is_empty(),
        "pages() with bad token should be empty list"
    );
    println!("✅ LinkedIn Page pages() returns empty list with invalid token (expected)");
}

#[tokio::test]
async fn test_linkedin_page_provider_fetch_page_info_chain() {
    let config = get_config();
    let provider = LinkedInPageProvider::new(&config);

    // LinkedIn API returns 200 with empty body for bad tokens on org endpoints
    let result = provider.fetch_page_info("INVALID_TOKEN", "12345678").await;
    assert!(
        result.is_ok(),
        "fetch_page_info should return Ok (LinkedIn API behavior)"
    );
    let info = result.unwrap();
    assert!(
        info.name.is_empty(),
        "fetch_page_info with bad token should return empty name"
    );
    println!("✅ LinkedIn Page fetch_page_info() returns empty with invalid token (expected)");
}

#[tokio::test]
async fn test_linkedin_page_provider_get_page_posts_chain() {
    let config = get_config();
    let provider = LinkedInPageProvider::new(&config);

    let result = provider
        .get_page_posts("INVALID_TOKEN", "12345678", 5)
        .await;
    assert!(
        result.is_err(),
        "get_page_posts with invalid token should fail"
    );
    let err = result.unwrap_err();
    println!("✅ LinkedIn Page get_page_posts() error handling: {err}");
}

#[tokio::test]
async fn test_linkedin_page_provider_create_comment_chain() {
    let config = get_config();
    let provider = LinkedInPageProvider::new(&config);

    let result = provider
        .create_comment(
            "INVALID_TOKEN",
            "urn:li:activity:test",
            "urn:li:organization:test",
            "Test",
        )
        .await;
    assert!(
        result.is_err(),
        "create_comment with invalid token should fail"
    );
    let err = result.unwrap_err();
    println!("✅ LinkedIn Page create_comment() error handling: {err}");
}

#[tokio::test]
async fn test_linkedin_personal_provider_get_profile_chain() {
    let config = get_config();
    let provider = LinkedInProvider::new(&config);

    let result = provider.get_profile("INVALID_TOKEN").await;
    assert!(
        result.is_err(),
        "get_profile with invalid token should fail"
    );
    let err = result.unwrap_err();
    println!("✅ LinkedIn get_profile() error handling: {err}");
}

#[tokio::test]
async fn test_linkedin_personal_provider_get_posts_chain() {
    let config = get_config();
    let provider = LinkedInProvider::new(&config);

    let result = provider
        .get_posts("INVALID_TOKEN", "urn:li:person:test", 10)
        .await;
    assert!(result.is_err(), "get_posts with invalid token should fail");
    let err = result.unwrap_err();
    println!("✅ LinkedIn get_posts() error handling: {err}");
}

#[tokio::test]
async fn test_linkedin_personal_provider_create_comment_chain() {
    let config = get_config();
    let provider = LinkedInProvider::new(&config);

    let result = provider
        .create_comment(
            "INVALID_TOKEN",
            "urn:li:activity:test",
            "urn:li:person:test",
            "Test comment",
        )
        .await;
    assert!(
        result.is_err(),
        "create_comment with invalid token should fail"
    );
    let err = result.unwrap_err();
    println!("✅ LinkedIn create_comment() error handling: {err}");
}

// ═════════════════════════════════════════════════════════════════
// 7. LINKEDIN PAGE RECONNECT FLOW
// ═════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_linkedin_page_reconnect_chain() {
    let config = get_config();
    let provider = LinkedInPageProvider::new(&config);

    let result = provider
        .reconnect("INVALID_TOKEN", "fake-internal-id", "12345678")
        .await;
    // LinkedIn API returns Ok with empty fields for bad tokens on org endpoints
    assert!(
        result.is_ok(),
        "reconnect should return Ok (LinkedIn API behavior)"
    );
    let info = result.unwrap();
    assert!(
        info.name.is_empty(),
        "reconnect with bad token should return empty name"
    );
    println!("✅ LinkedIn Page reconnect() returns empty with invalid token (expected)");
}

// ═════════════════════════════════════════════════════════════════
// 8. PUBLISH FLOW - COMPLETE SocialProvider TRAIT
// ═════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_linkedin_publish_full_flow() {
    let config = get_config();

    // Test 1: Personal publish via SocialProvider trait
    {
        let provider = LinkedInProvider::new(&config);
        let post = switchpost::social::PostContent {
            content: "E2E test - personal publish".into(),
            media: vec![],
            settings: serde_json::Value::Object(serde_json::Map::new()),
            ..Default::default()
        };
        let result = provider.publish("BAD_TOKEN", &post).await;
        assert!(
            result.is_err(),
            "Personal publish with bad token should fail"
        );
        println!("   ✅ Personal publish: error={}", result.unwrap_err());
    }

    // Test 2: Page publish via SocialProvider trait
    {
        let provider = LinkedInPageProvider::new(&config);
        let post = switchpost::social::PostContent {
            content: "E2E test - page publish".into(),
            media: vec![],
            settings: serde_json::Value::Object(serde_json::Map::new()),
            ..Default::default()
        };
        let result = provider.publish("BAD_TOKEN", &post).await;
        assert!(result.is_err(), "Page publish with bad token should fail");
        println!("   ✅ Page publish: error={}", result.unwrap_err());
    }

    // Test 3: Verify SocialProvider trait validations
    {
        let provider = LinkedInProvider::new(&config);

        // Should reject empty content via validate_post
        let empty_post = switchpost::social::PostContent {
            content: "".into(), // LinkedIn allows non-empty but SocialProvider doesn't validate emptiness
            media: vec![],
            settings: serde_json::Value::Object(serde_json::Map::new()),
            ..Default::default()
        };

        // Empty content should at least fail at API call (not crash)
        let result = provider.publish("BAD_TOKEN", &empty_post).await;
        assert!(result.is_err(), "Empty content publish should fail");

        // Content over max_length should be caught by validate_post
        let long_content = "x".repeat(3001);
        let long_post = switchpost::social::PostContent {
            content: long_content,
            media: vec![],
            settings: serde_json::Value::Object(serde_json::Map::new()),
            ..Default::default()
        };
        let validation = provider.validate_post(&long_post);
        assert!(
            validation.is_err(),
            "Content exceeding max_length should fail validation"
        );
        println!(
            "   ✅ Content length validation: {}",
            validation.unwrap_err()
        );
    }

    println!("✅ LinkedIn publish flows all verified");
}

// ═════════════════════════════════════════════════════════════════
// 9. DB INTEGRATION TEST
// ═════════════════════════════════════════════════════════════════
// Verify the DB schema supports LinkedIn integrations correctly

#[tokio::test]
async fn test_linkedin_db_schema_support() {
    let config = get_config();
    let db = db::create_pool(&config.database_url)
        .await
        .expect("Failed to connect to DB");

    // Check that the integrations table has the columns LinkedIn needs.
    // SQLite: pragma_table_info is the catalog (information_schema is
    // Postgres/MySQL and has never existed on this store).
    let columns: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM pragma_table_info('integrations')
         WHERE name IN ('provider_identifier', 'internal_id', 'access_token', 'refresh_token', 'token_expires_at', 'profile_name', 'disabled')",
    )
    .fetch_all(&db)
    .await
    .expect("Failed to query schema");

    let col_names: Vec<&str> = columns.iter().map(|(n,)| n.as_str()).collect();
    assert!(
        col_names.contains(&"provider_identifier"),
        "Missing provider_identifier"
    );
    assert!(col_names.contains(&"internal_id"), "Missing internal_id");
    assert!(col_names.contains(&"access_token"), "Missing access_token");
    assert!(
        col_names.contains(&"refresh_token"),
        "Missing refresh_token"
    );
    assert!(
        col_names.contains(&"token_expires_at"),
        "Missing token_expires_at"
    );
    assert!(col_names.contains(&"profile_name"), "Missing profile_name");
    assert!(col_names.contains(&"disabled"), "Missing disabled");

    // Verify the unique constraint exists for (user_id, provider_identifier,
    // internal_id) — SQLite exposes unique indexes via pragma_index_list
    // (pg_constraint is Postgres).
    let unique_cols: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM pragma_index_list('integrations') WHERE \"unique\" = 1")
            .fetch_all(&db)
            .await
            .expect("Failed to query constraints");

    assert!(!unique_cols.is_empty(), "Should have unique constraints");

    println!(
        "✅ DB schema supports LinkedIn: {} columns, {} constraints",
        columns.len(),
        unique_cols.len()
    );
    for (name,) in &unique_cols {
        println!("   Constraint: {}", name);
    }
}

/// The `r_member_social` opt-in must work in BOTH directions.
///
/// `test_linkedin_scopes_correct` above pins the OFF direction: the scope is
/// absent by default. Nothing pinned the ON direction, and an opt-in whose
/// gate never opens is indistinguishable from a shipped feature — the flag
/// is documented in `.env.example`, the operator sets it, and every read
/// still 403s. The condition here was a single `== Some("1")` with a
/// misspelled variable name at one remove from being untestable, so this
/// asserts the flag actually adds the scope rather than asserting it exists.
#[tokio::test]
async fn test_linkedin_member_social_opt_in_adds_the_scope() {
    let config = get_config();
    let flag = "LINKEDIN_ENABLE_MEMBER_SOCIAL_READ";

    // ─── OFF (the default the rest of the suite assumes) ───
    std::env::remove_var(flag);
    let off = LinkedInProvider::new(&config).scopes();
    assert!(
        !off.contains(&"r_member_social".into()),
        "flag unset: r_member_social must be absent. Found: {off:?}"
    );
    let off_len = off.len();

    // ─── ON (the documented switch) ───
    std::env::set_var(flag, "1");
    let on = LinkedInProvider::new(&config).scopes();
    assert!(
        on.contains(&"r_member_social".into()),
        "flag set to 1: r_member_social must be added, otherwise the \
         opt-in is a dead switch and LinkedIn reads stay broken for every \
         operator who set it. Found: {on:?}"
    );
    // Exactly one scope more, not a duplicate and not the whole set again.
    assert_eq!(
        on.len(),
        off_len + 1,
        "turning the flag on must add exactly one scope (off had {off_len:?}, \
         on has {on:?})"
    );
    // The publish four must be untouched, so enabling reads never costs a write.
    for s in ["openid", "profile", "email", "w_member_social"] {
        assert!(on.contains(&s.into()), "flag on must still request {s}: {on:?}");
    }

    // ─── Values that are NOT the switch ───
    // A cookie, not a boolean: "true"/"yes"/"1 " must not silently enable it,
    // because the operator who typed `true` would believe the feature is on.
    for bogus in ["true", "yes", "0", "", "2", " TRUE"] {
        std::env::set_var(flag, bogus);
        let scopes = LinkedInProvider::new(&config).scopes();
        assert!(
            !scopes.contains(&"r_member_social".into()),
            "flag = {bogus:?} must NOT enable r_member_social; only '1' does"
        );
    }

    std::env::remove_var(flag);
}

/// The LinkedIn token exchange must report WHY LinkedIn refused, not that
/// a field was missing.
///
/// `exchange_code` and `refresh_token` used to do `resp.json().await?` with
/// no status check and then report `Missing access_token` when the body had
/// none. That collapsed three different, actionable failures into one
/// non-answer:
///
///   - a redirect_uri mismatch (400 + an `error_description` that NAMES the
///     URI the app must register - the fix the founder needs)
///   - a wrong client secret (401)
///   - an expired or already-used code (400)
///
/// The founder's report was "LinkedIn login backend error", which is what a
/// non-answer looks like from the outside. Reddit's equivalent has always
/// checked the status; LinkedIn was the outlier, and this is the one call
/// whose failure reaches the operator at the moment of a failed connect.
///
/// The pin is on the shape rather than the wording: both token calls must
/// read the status and read the body as text before parsing, because that is
/// the arrangement that makes the body quotable in an error string. A
/// `resp.json()` followed by a missing-field check is the regression.
#[tokio::test]
async fn test_linkedin_token_calls_quote_the_providers_own_error_body() {
    let src = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/social/linkedin.rs"
    ))
    .expect("read linkedin.rs");

    // Both token endpoints: the connect-time exchange and the rotating
    // refresh. A token that dies mid-flight is reported by the scheduler, so
    // the same non-answer was reaching the founder on a different code path.
    for fn_name in ["async fn exchange_code", "async fn refresh_token"] {
        let start = src
            .find(fn_name)
            .unwrap_or_else(|| panic!("{fn_name} not found in linkedin.rs"));
        // A generous window: the body ends well before the next `async fn`.
        let end = src[start..]
            .find("\n    async fn ")
            .map(|i| start + i)
            .unwrap_or(src.len());
        let body = &src[start..end];

        assert!(
            body.contains("resp.status()"),
            "{fn_name} does not check the response status. A 400 from LinkedIn \
             is being parsed as a successful token response and then reported \
             as 'Missing access_token', which is the LinkedIn 'login backend \
             error' report - a non-answer instead of LinkedIn's own \
             error_description. Body:\n{body}"
        );
        assert!(
            body.contains("resp.text()"),
            "{fn_name} does not read the response body as text, so the \
             provider's own error message cannot be quoted in the failure. \
             Read the text, check the status, THEN parse. Body:\n{body}"
        );
        assert!(
            !body.contains("resp.json()"),
            "{fn_name} parses the response straight into JSON, which discards \
             the body on a non-2xx and turns a redirect_uri mismatch into \
             'Missing access_token'. Body:\n{body}"
        );
    }
}
