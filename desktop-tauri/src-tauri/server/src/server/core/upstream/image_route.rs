//! 带图请求的候选过滤：请求内容含图片时，只保留确认支持图片输入的候选提供商。
//!
//! 能力位取**生效值**（用户覆盖 > 上游声明 > models.dev），与 `/v1/models`
//! 的 `supports_images` 以及图片兼容的目标校验同源（`capability::images_for_channel`）。
//! 解析上游模型时走各家的映射（内置家 `catalog::wire_target_for_provider`、
//! 自定义家 `custom_providers::wire_model_for`），因此别名映射到视觉模型时按
//! 映射后的真实模型判定。
//!
//! 没有任何一家确认支持图片时**保留原候选链**（交给图片兼容规则或上游报错
//! 处理），不因目录缺声明把请求判死。

use serde_json::Value;

use crate::server::core::capability;
use crate::server::core::custom_providers;
use crate::server::core::providers::catalog;
use crate::server::core::routing_groups;

/// 一次带图候选过滤的结果。
pub(super) struct Selection {
    /// 过滤后的候选提供商（可能等于原链）。
    pub candidates: Vec<String>,
    /// 被跳过的候选及其图片能力三态（`Some(false)` 明确不支持，`None` 未声明）。
    pub skipped: Vec<(String, Option<bool>)>,
    /// 有候选但没有一家确认支持图片，已沿用原候选链。
    pub fallback: bool,
}

/// 请求体里是否带图片块（`image_url` / `input_image` / `image`）。
pub(super) fn request_has_images(body: &Value) -> bool {
    routing_groups::RequestNeeds::from_body(body).images
}

/// 该提供商为本次请求实际承载的上游模型是否支持图片输入（三态）。
///
/// `None` = 能力未声明或目录里找不到该模型；`Some(false)` = 明确不支持。
pub(super) fn provider_image_support(provider: &str, requested_model: &str) -> Option<bool> {
    let wire = if custom_providers::is_custom_provider_id(provider) {
        custom_providers::wire_model_for(provider, requested_model).0
    } else {
        catalog::wire_target_for_provider(requested_model, provider, None).model
    };
    routing_groups::catalog_model(provider, &wire)
        .and_then(|item| capability::images_for_channel(provider, &item))
}

/// 纯函数：按能力把候选分成「确认支持」与「被跳过」；没有一家支持时保留原链。
///
/// 只有一个候选时不做过滤（没有可换的目标，保留原有报错 / 图片兼容路径）。
pub(super) fn select_image_candidates(
    candidates: Vec<String>,
    mut support: impl FnMut(&str) -> Option<bool>,
) -> Selection {
    if candidates.len() <= 1 {
        return Selection { candidates, skipped: Vec::new(), fallback: false };
    }
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    for provider in &candidates {
        match support(provider) {
            Some(true) => kept.push(provider.clone()),
            other => skipped.push((provider.clone(), other)),
        }
    }
    if kept.is_empty() {
        return Selection { candidates, skipped: Vec::new(), fallback: true };
    }
    Selection { candidates: kept, skipped, fallback: false }
}

/// 被跳过候选的日志说明。
pub(super) fn skip_reason(support: Option<bool>) -> &'static str {
    if support == Some(false) { "不支持图片输入" } else { "图片输入能力未声明" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn request_has_images_recognizes_chat_and_anthropic_blocks() {
        let chat = json!({
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": "看图" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
                ]
            }]
        });
        assert!(request_has_images(&chat));

        let anthropic = json!({
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }
                ]
            }]
        });
        assert!(request_has_images(&anthropic));

        let text_only = json!({
            "messages": [{ "role": "user", "content": "你好" }]
        });
        assert!(!request_has_images(&text_only));
    }

    #[test]
    fn select_keeps_only_providers_that_explicitly_support_images() {
        let selection = select_image_candidates(names(&["loomy", "trae-cn", "workbuddy-intl"]), |provider| match provider {
            "loomy" => Some(false),
            "trae-cn" | "workbuddy-intl" => Some(true),
            _ => None,
        });
        assert_eq!(selection.candidates, names(&["trae-cn", "workbuddy-intl"]));
        assert_eq!(selection.skipped, vec![("loomy".to_string(), Some(false))]);
        assert!(!selection.fallback);
    }

    #[test]
    fn select_skips_undeclared_when_another_candidate_supports_images() {
        let selection = select_image_candidates(names(&["unknown", "vision"]), |provider| match provider {
            "unknown" => None,
            "vision" => Some(true),
            _ => None,
        });
        assert_eq!(selection.candidates, names(&["vision"]));
        assert_eq!(selection.skipped, vec![("unknown".to_string(), None)]);
        assert!(!selection.fallback);
    }

    #[test]
    fn select_falls_back_to_original_chain_when_nobody_supports_images() {
        let original = names(&["text-a", "unknown-b"]);
        let selection = select_image_candidates(original.clone(), |provider| match provider {
            "text-a" => Some(false),
            _ => None,
        });
        assert_eq!(selection.candidates, original);
        assert!(selection.skipped.is_empty());
        assert!(selection.fallback);
    }

    #[test]
    fn select_leaves_single_candidate_untouched() {
        let selection = select_image_candidates(names(&["only"]), |_| Some(false));
        assert_eq!(selection.candidates, names(&["only"]));
        assert!(selection.skipped.is_empty());
        assert!(!selection.fallback);
    }
}
