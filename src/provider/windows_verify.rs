use super::*;
use proptest::prelude::*;
use serde_json::json;

fn chunk(delta: Value) -> Value {
    json!({"choices":[{"delta":delta}]})
}

fn translate(events: &mut crate::anthropic::Events, acc: &mut Accumulator, event: Value) {
    if let Some(chunk) = events.translate(event) {
        acc.push_chunk(chunk).expect("translated event");
    }
}

proptest! {
    #![proptest_config(crate::windows_verify::config(512))]
    #[test]
    fn anthropic_stream_translates_tool_arguments_usage_and_finish(
        input in 1u64..10_000, cached in 0u64..10_000, output in 1u64..500,
        parts in prop::collection::vec("[a-z0-9]{0,16}", 1..5), truncated in any::<bool>(),
    ) {
        let mut events = crate::anthropic::Events::default();
        let mut acc = Accumulator::default();
        translate(&mut events, &mut acc, json!({"type":"message_start",
            "message":{"usage":{"input_tokens":input,"cache_read_input_tokens":cached}}}));
        translate(&mut events, &mut acc, json!({"type":"content_block_start","index":0,
            "content_block":{"type":"thinking","thinking":"part "}}));
        translate(&mut events, &mut acc, json!({"type":"content_block_delta","index":0,
            "delta":{"type":"thinking_delta","thinking":"two"}}));
        for (index, value) in parts.iter().enumerate() {
            let id = format!("test-{index}");
            translate(&mut events, &mut acc, json!({"type":"content_block_start","index":index+1,
                "content_block":{"type":"tool_use","id":id,"name":"read_file","input":{}}}));
            for partial in ["{\"k\":", &json!(format!("中{value}")).to_string(), "}"] {
                translate(&mut events, &mut acc, json!({"type":"content_block_delta","index":index+1,
                    "delta":{"type":"input_json_delta","partial_json":partial}}));
            }
        }
        let stop_reason = if truncated { "max_tokens" } else { "tool_use" };
        translate(&mut events, &mut acc, json!({"type":"message_delta","delta":{"stop_reason":stop_reason},
            "usage":{"output_tokens":output}}));
        let result = acc.finish();
        if truncated {
            let error = result.expect_err("truncated calls cannot execute");
            prop_assert_eq!(error.downcast_ref::<crate::errors::OperatorError>().map(|error| error.code),
                Some(ErrorCode::IncompleteGeneration));
        } else {
            let result = result.expect("finished Anthropic result");
            prop_assert_eq!(result.finish_reason.as_deref(), Some("tool_calls"));
            let usage = result.usage.expect("merged usage");
            prop_assert_eq!(&usage["prompt_tokens"], input);
            prop_assert_eq!(&usage["cached_tokens"], cached);
            prop_assert_eq!(&usage["completion_tokens"], output);
            prop_assert_eq!(&usage["prompt_tokens_uncached"], true);
            let BlockContent::Reasoning {text} = &result.blocks[0].content else { panic!("reasoning missing"); };
            prop_assert_eq!(text, "part two");
            for (index, value) in parts.iter().enumerate() {
                let BlockContent::Tool {call_id, name, arguments, ..} = &result.blocks[index+1].content else { panic!("tool missing"); };
                prop_assert_eq!(call_id, &format!("test-{index}"));
                prop_assert_eq!(name, "read_file");
                prop_assert_eq!(serde_json::from_str::<Value>(arguments)?, json!({"k":format!("中{value}")}));
            }
        }
    }

    #[test]
    fn fragmented_multi_call_stream_and_anthropic_replay(
        pieces in prop::collection::vec((any::<u8>(), any::<u8>(), "[a-z0-9]{0,12}"), 1..7),
    ) {
        let args: Vec<_> = pieces.iter().map(|(_, _, value)| json!({"value":format!("中{value}🙂")}).to_string()).collect();
        let mut arrival: Vec<_> = (0..pieces.len()).collect();
        arrival.sort_unstable_by_key(|&idx| (pieces[idx].0, idx));
        let mut acc = Accumulator::default();
        let mut cuts = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let boundaries: Vec<_> = arg.char_indices().map(|(at, _)| at).chain([arg.len()]).collect();
            cuts.push(boundaries[usize::from(pieces[index].1) % boundaries.len()]);
        }
        for &index in &arrival {
            acc.push_chunk(chunk(json!({"reasoning_content":format!("r{index}")}))).expect("reasoning fragment");
            acc.push_chunk(chunk(json!({"tool_calls":[{
                "index":index,"id":format!("call-{index}"),
                "function":{"name":"read_file","arguments":&args[index][..cuts[index]]}
            }]}))).expect("first tool fragment");
        }
        acc.push_chunk(chunk(json!({"content":"after tools"}))).expect("text fragment");
        for &index in arrival.iter().rev() {
            acc.push_chunk(chunk(json!({"tool_calls":[{
                "index":index,"function":{"arguments":&args[index][cuts[index]..]}
            }]}))).expect("second tool fragment");
        }
        acc.push_chunk(json!({"choices":[{"finish_reason":"tool_calls"}]})).expect("tool finish");
        let generation = acc.finish().expect("complete generation");
        let mut calls = Vec::new();
        for (position, &index) in arrival.iter().enumerate() {
            let BlockContent::Reasoning { text } = &generation.blocks[2*position].content else {
                panic!("reasoning block moved");
            };
            prop_assert_eq!(text, &format!("r{index}"));
            let BlockContent::Tool { call_id, name, arguments, .. } = &generation.blocks[2*position+1].content else {
                panic!("tool block moved");
            };
            prop_assert_eq!(call_id, &format!("call-{position}"));
            prop_assert_eq!(arguments, &args[position]);
            calls.push(json!({"id":call_id,"function":{"name":name,"arguments":arguments}}));
        }
        prop_assert_eq!(generation.text(), "after tools");
        let mut wire = vec![json!({"role":"system","content":"base"}),json!({"role":"user","content":"start"}),
            json!({"role":"assistant","content":"calling","tool_calls":calls})];
        for index in 0..pieces.len() {
            wire.push(json!({"role":"tool","tool_call_id":format!("call-{index}"),"content":format!("result-{index}")}));
        }
        wire.extend([json!({"role":"user","content":"rules"}),json!({"role":"user","content":"steering"})]);
        let request = crate::anthropic::request(&json!({"messages":wire}));
        let messages = request["messages"].as_array().expect("Anthropic messages");
        prop_assert_eq!(messages.len(), 3);
        prop_assert_eq!(&request["system"], "base");
        let assistant = messages[1]["content"].as_array().expect("tool use content");
        let user = messages[2]["content"].as_array().expect("tool results");
        for (index, arg) in args.iter().enumerate() {
            let id = format!("call-{index}");
            prop_assert_eq!(&assistant[index + 1]["id"], &id);
            prop_assert_eq!(&assistant[index + 1]["input"], &serde_json::from_str::<Value>(arg)?);
            prop_assert_eq!(&user[index]["tool_use_id"], &id);
            prop_assert_eq!(&user[index]["type"], "tool_result");
            prop_assert_eq!(&user[index]["content"], &format!("result-{index}"));
        }
        prop_assert_eq!(&user[args.len()]["text"], "rules");
        prop_assert_eq!(&user[args.len()+1]["text"], "steering");
    }
}
