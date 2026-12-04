use super::*;
use proptest::prelude::*;
use std::collections::HashSet;

proptest! {
    #![proptest_config(crate::windows_verify::config(256))]
    #[test]
    fn valid_checkpoint_sequences_preserve_pinned_turns_tools_and_rules(
        changes in prop::collection::vec((1usize..7, any::<bool>(), 0u8..3), 2..10),
    ) {
        let (mut data, run, _) = fixture();
        let template = data.messages[1].clone();
        let mut expected_rules: Option<String> = None;
        let mut last_was_compacted = false;
        for (step, (tail, merge, rule)) in changes.into_iter().enumerate() {
            let prompt = format!("user-{step}");
            data.messages.push(session::Message::user(session::MessageId::new(), run.clone(), prompt.clone(), false));
            let mut tool = template.clone();
            tool.id = session::MessageId::new();
            tool.blocks_mut()[0].id = session::BlockId::new();
            if let session::BlockContent::Tool { call_id, metadata, .. } = &mut tool.blocks_mut()[0].content {
                *call_id = format!("step-{step}");
                if rule != 0 {
                    expected_rules = (rule == 1).then(|| format!("version-for-step-{step}"));
                    metadata.get_or_insert_with(Default::default).instruction_changes.push(crate::files::InstructionChange {
                        path: "src/AGENTS.md".into(), content: expected_rules.as_deref().map(Into::into)
                    });
                }
            }
            let last_tool_id = tool.id.clone();
            data.messages.push(tool);
            let spans = closed_spans(&data, None);
            let keep_user = spans.iter().rfind(|span| span.message.role == session::Role::User).expect("last user").message.id.clone();
            if let Some(selection) = select_range(&data, &spans, spans.len().saturating_sub(tail), merge) {
                prop_assert!(!selection.ids.contains(&keep_user) && !selection.ids.contains(&last_tool_id));
                stage_summary(&mut data, &run, &selection, &summary("Retained task state.", "stop")).expect("stage summary");
                last_was_compacted = true;
            }
            let mut covered = HashSet::new();
            for checkpoint in &data.projection.checkpoints {
                for id in &checkpoint.source_ids {
                    prop_assert!(covered.insert(id));
                    prop_assert!(data.messages.iter().any(|msg| msg.id == *id && msg.role != session::Role::Summary));
                }
            }
            let current = current_instruction_message(&data);
            if let Some(expected) = &expected_rules {
                prop_assert!(current.as_ref().is_some_and(|value| value.to_string().contains(expected)));
            } else {
                prop_assert!(current.is_none());
            }
            let projected = project_messages(&data, &run, "", "", true, None).messages;
            let mut outstanding = HashSet::new();
            for part in &projected {
                if part["role"] == "assistant" {
                    prop_assert!(outstanding.is_empty());
                    for call in part["tool_calls"].as_array().into_iter().flatten() {
                        prop_assert!(outstanding.insert(call["id"].as_str().expect("tool id")));
                    }
                } else if part["role"] == "tool" {
                    prop_assert!(outstanding.remove(part["tool_call_id"].as_str().expect("result id")));
                } else {
                    prop_assert!(outstanding.is_empty());
                }
            }
            prop_assert!(outstanding.is_empty());
            let last_call = format!("step-{step}");
            prop_assert!(projected.iter().any(|part| part["role"] == "tool" && part["tool_call_id"] == last_call));
        }
        // The shortest runs can legally retain all original spans.
        if last_was_compacted {
            prop_assert!(!data.projection.checkpoints.is_empty());
        }
    }
}
