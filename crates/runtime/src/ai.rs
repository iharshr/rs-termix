use super::*;
pub fn request(ai: &Ai, message: &str) -> reqwest::RequestBuilder {
    ai.client.post(format!("{}/chat/completions",ai.base)).bearer_auth(&ai.key).json(&json!({"model":ai.model,"messages":[{"role":"user","content":message}],"max_tokens":2048}))
}
pub fn reply(
    status: reqwest::StatusCode,
    bytes: &[u8],
) -> std::result::Result<String, &'static str> {
    if !status.is_success() {
        return Err("AI provider rejected the request; check credentials and model");
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid AI provider response")?;
    value["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned)
        .ok_or("AI provider returned no reply")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_message_sent_and_credentials_redacted() {
        let ai = Ai {
            client: reqwest::Client::new(),
            key: "secret-api-key".into(),
            base: "https://api.deepseek.com".into(),
            model: "deepseek-flash".into(),
        };
        let request = request(&ai, "Explicit user text").build().unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://api.deepseek.com/chat/completions"
        );
        assert!(
            request
                .headers()
                .get("authorization")
                .unwrap()
                .is_sensitive()
        );
        let payload: Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(
            payload,
            json!({"model":"deepseek-flash","messages":[{"role":"user","content":"Explicit user text"}],"max_tokens":2048})
        );
        assert!(!format!("{request:?}").contains("secret-api-key"));
    }
    #[test]
    fn provider_success_and_sanitized_failures() {
        assert_eq!(
            reply(
                reqwest::StatusCode::OK,
                br#"{"choices":[{"message":{"content":"Hello"}}]}"#
            )
            .unwrap(),
            "Hello"
        );
        for (status, body) in [
            (
                reqwest::StatusCode::UNAUTHORIZED,
                b"secret key echoed".as_slice(),
            ),
            (reqwest::StatusCode::OK, b"not json".as_slice()),
            (reqwest::StatusCode::OK, b"{}".as_slice()),
        ] {
            let error = reply(status, body).unwrap_err();
            assert!(!error.contains("secret"));
        }
    }
}
