// Esquema Diesel. Debe coincidir con `migrations/`; los tests de cada módulo
// insertan y leen todas las columnas, así que un desajuste los hace fallar.

diesel::table! {
    repositories (id) {
        id -> Integer,
        path -> Text,
        alias -> Nullable<Text>,
        favorite -> Bool,
        missing -> Bool,
        created_at_ms -> BigInt,
        last_opened_at_ms -> Nullable<BigInt>,
    }
}

diesel::table! {
    repository_groups (repository_id, group_name) {
        repository_id -> Integer,
        group_name -> Text,
    }
}

diesel::table! {
    session_tabs (id) {
        id -> Integer,
        profile -> Text,
        position -> Integer,
        repository_id -> Integer,
        alias -> Nullable<Text>,
        active -> Bool,
    }
}

diesel::table! {
    activity_log (id) {
        id -> Integer,
        at_ms -> BigInt,
        scope -> Text,
        repository_id -> Nullable<Integer>,
        level -> Text,
        message -> Text,
        duration_ms -> Nullable<BigInt>,
        details -> Nullable<Text>,
    }
}

diesel::table! {
    audit_log (id) {
        id -> Integer,
        at_ms -> BigInt,
        origin -> Text,
        repository_path -> Nullable<Text>,
        operation -> Text,
        command -> Nullable<Text>,
        exit_code -> Nullable<Integer>,
        refs_before -> Nullable<Text>,
        refs_after -> Nullable<Text>,
    }
}

diesel::table! {
    telemetry_queue (id) {
        id -> Integer,
        at_ms -> BigInt,
        name -> Text,
        payload -> Text,
    }
}

diesel::table! {
    accounts (id) {
        id -> Integer,
        kind -> Text,
        host -> Text,
        username -> Text,
        api_base -> Nullable<Text>,
        created_at_ms -> BigInt,
    }
}

diesel::table! {
    repository_accounts (repository_id) {
        repository_id -> Integer,
        account_id -> Integer,
    }
}

diesel::table! {
    launchpad_items (item_key) {
        item_key -> Text,
        pinned -> Bool,
        snoozed_until_ms -> Nullable<BigInt>,
    }
}

diesel::table! {
    launchpad_views (name) {
        name -> Text,
        show -> Text,
        filter -> Text,
        created_at_ms -> BigInt,
    }
}

diesel::table! {
    hosting_cache (cache_key) {
        cache_key -> Text,
        payload -> Text,
        fetched_at_ms -> BigInt,
    }
}

diesel::table! {
    app_state (state_key) {
        state_key -> Text,
        payload -> Text,
        updated_at_ms -> BigInt,
    }
}

diesel::table! {
    repo_settings (repository_id, setting) {
        repository_id -> Integer,
        setting -> Text,
        value -> Text,
    }
}

diesel::table! {
    ai_usage (id) {
        id -> Integer,
        at_ms -> BigInt,
        feature -> Text,
        provider -> Text,
        model -> Text,
        sent_bytes -> BigInt,
        received_bytes -> BigInt,
        redacted -> Integer,
        ok -> Bool,
    }
}

diesel::joinable!(repository_accounts -> repositories (repository_id));
diesel::joinable!(repo_settings -> repositories (repository_id));
diesel::joinable!(repository_groups -> repositories (repository_id));
diesel::joinable!(repository_accounts -> accounts (account_id));
diesel::joinable!(session_tabs -> repositories (repository_id));
diesel::joinable!(activity_log -> repositories (repository_id));

diesel::allow_tables_to_appear_in_same_query!(
    repositories,
    repository_groups,
    session_tabs,
    activity_log,
    audit_log,
    telemetry_queue,
    accounts,
    repository_accounts,
    launchpad_items,
    launchpad_views,
    hosting_cache,
    app_state,
    repo_settings,
    ai_usage,
);
