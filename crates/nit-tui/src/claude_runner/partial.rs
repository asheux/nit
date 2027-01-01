//! Public direct-chat text is a temporary preview. The final result, token
//! counts, tool effects and approval decisions all use complete CLI records.
use super::TurnStream;
use crossbeam_channel::Sender;
use nit_core::AgentBusEvent;
use serde_json::Value;

#[derive(Default)]
pub(super) struct Preview {
    index: Option<u64>,
    content: crate::runner_output::LiveText,
}

impl TurnStream {
    pub(super) fn partial(
        &mut self,
        frame: &Value,
        events: &Sender<AgentBusEvent>,
        model: &str,
        mission: &Option<String>,
    ) {
        let event = &frame["event"];
        if frame["isReplay"] == true
            || !frame["parent_tool_use_id"].is_null()
            || event["isReplay"] == true
            || !event["parent_tool_use_id"].is_null()
            || !super::direct_chat(model, mission.as_deref())
        {
            return;
        }
        let index = event["index"].as_u64();
        let mut flush = false;
        match event["type"].as_str() {
            Some("content_block_start") => {
                self.preview = Preview::default();
                let block = &event["content_block"];
                if block["type"] == "tool_use" {
                    self.observe_stage("content_block_start", event, events, model, mission);
                } else if block["type"] == "text" && index.is_some() {
                    self.preview.index = index;
                    self.preview.content.push(block["text"].as_str());
                }
            }
            Some("content_block_delta")
                if index.is_some()
                    && self.preview.index == index
                    && event["delta"]["type"] == "text_delta" =>
            {
                self.preview.content.push(event["delta"]["text"].as_str());
            }
            Some("content_block_stop") if self.preview.index == index => {
                self.preview.index = None;
                flush = true;
            }
            Some("message_start" | "message_stop") => {
                self.preview.index = None;
                flush = true;
            }
            _ => return,
        }
        self.publish_preview(events, model, mission, flush);
    }

    pub(super) fn publish_preview(
        &mut self,
        events: &Sender<AgentBusEvent>,
        model: &str,
        mission: &Option<String>,
        flush: bool,
    ) {
        self.preview.content.publish(events, model, mission, flush);
    }
}
