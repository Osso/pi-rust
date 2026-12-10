//! Service-account and ADC credentials, JWT signing and token exchange.

use super::*;

pub(super) fn token_request_body(grant: &CredentialGrant) -> Result<(String, &'static str), GoogleRequestError> {
    match grant {
        CredentialGrant::ServiceAccount {
            client_email,
            private_key,
        } => {
            let assertion = sign_service_account_jwt(client_email, private_key)?;
            let body = crate::auth::oauth::support::form_encode(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ]);
            Ok((body, "application/json"))
        }
        CredentialGrant::AuthorizedUser {
            client_id,
            client_secret,
            refresh_token,
        } => {
            let body = crate::auth::oauth::support::form_encode(&[
                ("refresh_token", refresh_token.as_str()),
                ("client_id", client_id.as_str()),
                ("client_secret", client_secret.as_str()),
                ("grant_type", "refresh_token"),
            ]);
            Ok((body, "*/*"))
        }
    }
}

pub(super) fn token_exchange_error(status: u16, grant: &CredentialGrant, body: &str) -> GoogleRequestError {
    let parsed = parse_lossless(body).ok();
    let message = parsed
        .as_ref()
        .and_then(|response| token_grant_error_message(grant, response))
        .unwrap_or_else(|| format!("Request failed with status code {status}").into());
    GoogleRequestError::new(message, Some(f64::from(status)))
}

fn token_grant_error_message(grant: &CredentialGrant, response: &JsValue) -> Option<JsString> {
    let error = response.get("error")?.as_string().filter(|error| !error.is_empty())?;
    let description = response.get("error_description").and_then(JsValue::as_string);
    let message = match grant {
        // gtoken appends the description to the JWT grant error.
        CredentialGrant::ServiceAccount { .. } => {
            let description = description.cloned().unwrap_or_else(|| "undefined".into());
            error.clone() + ": " + description
        }
        // OAuth2Client keeps Gaxios's error string unless refresh requires ReAuth.
        CredentialGrant::AuthorizedUser { .. } => {
            let requires_reauth = description.is_some_and(|text| fold_ascii_error_text(text).contains("reauth"));
            if error == "invalid_grant" && requires_reauth {
                stringify_lossless(response).into()
            } else {
                error.clone()
            }
        }
    };
    Some(message)
}

fn sign_service_account_jwt(client_email: &str, private_key: &str) -> Result<String, GoogleRequestError> {
    let issued_at = now_seconds();
    let mut claims = Map::new();
    claims.insert("iss".to_owned(), Value::String(client_email.to_owned()));
    claims.insert("scope".to_owned(), Value::String(VERTEX_SCOPE.to_owned()));
    claims.insert("aud".to_owned(), Value::String(GOOGLE_TOKEN_URL.to_owned()));
    claims.insert("exp".to_owned(), json!(issued_at + JWT_LIFETIME_SECONDS));
    claims.insert("iat".to_owned(), json!(issued_at));
    let header = json!({"alg": "RS256"});
    let signing_input = format!(
        "{}.{}",
        crate::auth::oauth::pkce::base64url_encode(header.to_string().as_bytes()),
        crate::auth::oauth::pkce::base64url_encode(
            serde_json::to_string(&Value::Object(claims))
                .unwrap_or_default()
                .as_bytes()
        )
    );
    let key = rsa::RsaPrivateKey::from_pkcs8_pem(private_key)
        .or_else(|_| rsa::RsaPrivateKey::from_pkcs1_pem(private_key))
        .map_err(|error| GoogleRequestError::new(error.to_string(), None))?;
    let signature = SigningKey::<Sha256>::new(key).sign(signing_input.as_bytes());
    Ok(format!(
        "{signing_input}.{}",
        crate::auth::oauth::pkce::base64url_encode(&signature.to_vec())
    ))
}

pub(super) fn load_credentials(key_filename: Option<&JsString>) -> Result<Credentials, GoogleRequestError> {
    let path = key_filename
        .cloned()
        .or_else(|| get_provider_env_value("GOOGLE_APPLICATION_CREDENTIALS", None))
        .or_else(well_known_adc_path);
    let Some(path) = path else {
        return Err(GoogleRequestError::new(
            "Could not load the default credentials. Browse to https://cloud.google.com/docs/authentication/getting-started for more information.",
            None,
        ));
    };
    // google-auth-library reads the credential stream with setEncoding("utf8").
    let bytes = std::fs::read(encode_node_utf8(&path))
        .map_err(|error| GoogleRequestError::new(format!("Unable to read the credential file: {error}"), None))?;
    let mut credentials = parse_credentials(&String::from_utf8_lossy(&bytes))?;
    // GoogleAuth applies the process override during ADC discovery, not for keyFilename.
    if key_filename.is_none()
        && let Some(quota_project_id) = get_provider_env_value("GOOGLE_CLOUD_QUOTA_PROJECT", None)
    {
        credentials.quota_project_id = Some(quota_project_id);
    }
    Ok(credentials)
}

fn well_known_adc_path() -> Option<JsString> {
    let home = pi_js_compat::process_env::get("HOME")?;
    let path = std::path::Path::new(&home).join(".config/gcloud/application_default_credentials.json");
    path.is_file().then(|| JsString::from(path.to_string_lossy().as_ref()))
}

fn parse_credentials(contents: &str) -> Result<Credentials, GoogleRequestError> {
    let value: Value = pi_js_compat::js_json::parse(contents)
        .map_err(|error| GoogleRequestError::new(format!("Unable to parse the credential file: {error}"), None))?;
    let grant = match value.get("type").and_then(Value::as_str) {
        Some("authorized_user") => CredentialGrant::AuthorizedUser {
            client_id: required_string(&value, "client_id")?,
            client_secret: required_string(&value, "client_secret")?,
            refresh_token: required_string(&value, "refresh_token")?,
        },
        Some("service_account") | None => CredentialGrant::ServiceAccount {
            client_email: required_string(&value, "client_email")?,
            private_key: required_string(&value, "private_key")?,
        },
        Some(other) => {
            return Err(GoogleRequestError::new(
                format!("Unsupported application default credential type: {other}"),
                None,
            ));
        }
    };
    let quota_project_id = value
        .get("quota_project_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(JsString::from);
    Ok(Credentials {
        grant,
        quota_project_id,
    })
}

fn required_string(value: &Value, key: &str) -> Result<String, GoogleRequestError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            GoogleRequestError::new(format!("The incoming JSON object does not contain a {key} field"), None)
        })
}

pub(super) fn parse_access_token(
    status: u16,
    text: &str,
    now: f64,
    quota_project_id: Option<JsString>,
) -> Result<AccessToken, GoogleRequestError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| GoogleRequestError::new("invalid token response", Some(f64::from(status))))?;
    let access_token = value
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| GoogleRequestError::new("invalid token response", Some(f64::from(status))))?
        .to_owned();
    let expires_in = value.get("expires_in").and_then(Value::as_f64).unwrap_or(0.0);
    Ok(AccessToken {
        value: access_token,
        expires_at: now + expires_in * 1000.0,
        quota_project_id,
    })
}
