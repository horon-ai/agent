//! Models that refuse a request because it carries an image.
//!
//! A text-only model answers an attached picture, or one a tool read, with an
//! error, and the same history would be refused on every later turn. The
//! refusal is remembered per model, like a profile that declares its model
//! without image input: the requests carry a note where the image was. The stored conversation keeps the image, so a model that can see it
//! still gets it after a switch.

use horon_agent_message_types::{ContentBlock, Message};
use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};

const NOTE: &str = "[Image omitted: this model reads text only and cannot see it. Say so if the task needs the image.]";

/// How servers say that the model, not this one image, is the problem.
const NO_IMAGE_INPUT: &[&str] = &[
    "image input is not supported",
    "image input is not enabled",
    "image input modality is not enabled",
    "image inputs are not supported",
    "images are not supported",
    "not support image",
    "n't support image",
    "that support image input",
    "not support vision",
    "missing data required for image input",
    "image_url is only supported by certain models",
    "not a multimodal model",
    "not support multimodal",
    "at most 0 image",
    "unknown variant `image_url`",
];

/// Words of a refusal that is about one image and not about the model.
const ONE_IMAGE: &[&str] = &[
    "format",
    "mime",
    "media type",
    "media_type",
    "larger",
    "size",
    "dimension",
];

#[derive(Debug, Default)]
pub(super) struct TextOnlyModels(Mutex<HashSet<String>>);

impl FromIterator<String> for TextOnlyModels {
    fn from_iter<I: IntoIterator<Item = String>>(models: I) -> Self {
        Self(Mutex::new(models.into_iter().collect()))
    }
}

impl TextOnlyModels {
    fn models(&self) -> MutexGuard<'_, HashSet<String>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn contains(&self, model: &str) -> bool {
        self.models().contains(model)
    }

    /// `messages` as `model` can take them.
    pub(super) fn readable<'a>(&self, model: &str, messages: &'a [Message]) -> Cow<'a, [Message]> {
        if !has_image(messages) || !self.contains(model) {
            return Cow::Borrowed(messages);
        }
        let mut readable = messages.to_vec();
        for block in readable.iter_mut().flat_map(|message| &mut message.content) {
            if matches!(block, ContentBlock::Image { .. }) {
                *block = ContentBlock::Text {
                    text: NOTE.to_string(),
                    cache_control: None,
                };
            }
        }
        Cow::Owned(readable)
    }

    /// Whether the refusal says that `model` takes no images and `messages`
    /// held one, so the request is worth sending once more without it.
    pub(super) fn learn(&self, status: u16, error_body: &str, model: &str, messages: &[Message]) -> bool {
        has_image(messages) && refuses_images(status, error_body) && self.models().insert(model.to_string())
    }
}

fn has_image(messages: &[Message]) -> bool {
    messages
        .iter()
        .flat_map(|message| &message.content)
        .any(|block| matches!(block, ContentBlock::Image { .. }))
}

fn refuses_images(status: u16, error_body: &str) -> bool {
    let error = error_body.to_ascii_lowercase();
    // llama.cpp answers 500, OpenRouter 404.
    matches!(status, 400 | 404 | 415 | 422 | 500 | 501)
        && NO_IMAGE_INPUT.iter().any(|words| error.contains(words))
        && !ONE_IMAGE.iter().any(|words| error.contains(words))
}

#[cfg(test)]
mod tests {
    use super::{TextOnlyModels, refuses_images};
    use horon_agent_message_types::{ContentBlock, Message};

    #[test]
    fn a_model_without_images_is_told_from_a_bad_image() {
        for (status, body, expected) in [
            (
                500,
                "image input is not supported - hint: if this is unexpected, you may need to provide the mmproj",
                true,
            ),
            (404, "No endpoints found that support image input", true),
            (
                400,
                "Invalid content type. image_url is only supported by certain models.",
                true,
            ),
            (400, "At most 0 image(s) may be provided in one prompt.", true),
            (
                400,
                "Failed to deserialize: messages[3]: unknown variant `image_url`, expected `text`",
                true,
            ),
            (
                400,
                "You uploaded an unsupported image. Please make sure your image has of one the following formats",
                false,
            ),
            (400, "This model does not support images larger than 5 MB", false),
            (400, "At most 1 image(s) may be provided in one request", false),
            (429, "image input is not supported", false),
        ] {
            assert_eq!(refuses_images(status, body), expected, "{status} {body}");
        }
    }

    #[test]
    fn only_the_refusing_model_loses_the_image_and_only_in_the_request() {
        let messages = [Message::user_with_images(
            "what is this",
            vec![("image/png".into(), "AAAA".into())],
        )];
        let models = TextOnlyModels::default();
        assert!(!models.learn(400, "image input is not supported", "text", &[Message::user("hi")]));
        assert!(models.learn(400, "image input is not supported", "text", &messages));
        assert!(
            !models.learn(400, "image input is not supported", "text", &messages),
            "a second refusal ends the request"
        );
        let images = |model: &str| {
            let readable = models.readable(model, &messages);
            readable
                .iter()
                .flat_map(|message| &message.content)
                .filter(|block| matches!(block, ContentBlock::Image { .. }))
                .count()
        };
        assert_eq!((images("text"), images("vision")), (0, 1));
    }
}
