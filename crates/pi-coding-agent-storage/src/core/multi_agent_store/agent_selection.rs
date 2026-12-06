use super::*;

impl MultiAgentStore {
    pub fn select_agent_view(&self, agent_id: &JsString) -> Option<AgentSnapshot> {
        match self.select_agent_view_with_status(agent_id) {
            AgentViewSelectionResult::Ok(agent) => Some(*agent),
            AgentViewSelectionResult::NotFound { .. } => None,
        }
    }

    pub fn select_agent_view_with_status(&self, agent_id: &JsString) -> AgentViewSelectionResult {
        let mut state = self.lock();
        let Some(agent) = state.agents.get(agent_id) else {
            return AgentViewSelectionResult::NotFound {
                agent_id: agent_id.to_owned(),
            };
        };
        let selected_id = agent.id.clone();
        let snapshot = copy_agent(agent);
        state.selected_agent_id = Some(selected_id);
        AgentViewSelectionResult::Ok(Box::new(snapshot))
    }

    pub fn select_active_agent_target(&self, agent_id: &JsString) -> Option<AgentSnapshot> {
        match self.select_active_agent_target_with_status(agent_id) {
            ActiveAgentTargetSelectionResult::Ok(agent) => Some(*agent),
            _ => None,
        }
    }

    pub fn select_active_agent_target_with_status(&self, agent_id: &JsString) -> ActiveAgentTargetSelectionResult {
        let mut state = self.lock();
        let Some(agent) = state.agents.get(agent_id) else {
            return ActiveAgentTargetSelectionResult::NotFound {
                agent_id: agent_id.to_owned(),
            };
        };
        if !is_active_lifecycle(agent.lifecycle) {
            return ActiveAgentTargetSelectionResult::Inactive {
                agent: Box::new(copy_agent(agent)),
            };
        }
        let selected_id = agent.id.clone();
        let snapshot = copy_agent(agent);
        state.selected_agent_id = Some(selected_id);
        ActiveAgentTargetSelectionResult::Ok(Box::new(snapshot))
    }

    pub fn select_agent_slot(&self, slot_index: i64) -> Option<AgentSnapshot> {
        match self.select_agent_slot_with_status(slot_index) {
            AgentViewSelectionResult::Ok(agent) => Some(*agent),
            AgentViewSelectionResult::NotFound { .. } => None,
        }
    }

    pub fn select_agent_slot_with_status(&self, slot_index: i64) -> AgentViewSelectionResult {
        let mut state = self.lock();
        let Some(selected_agent) = find_agent_for_slot_selection(&state, slot_index) else {
            return AgentViewSelectionResult::NotFound {
                agent_id: slot_index.to_string().into(),
            };
        };
        let selected_id = selected_agent.id.clone();
        let snapshot = copy_agent(&selected_agent);
        state.selected_agent_id = Some(selected_id);
        AgentViewSelectionResult::Ok(Box::new(snapshot))
    }

    pub fn select_active_agent_slot_target(&self, slot_index: i64) -> Option<AgentSnapshot> {
        match self.select_active_agent_slot_target_with_status(slot_index) {
            ActiveAgentTargetSelectionResult::Ok(agent) => Some(*agent),
            _ => None,
        }
    }

    pub fn select_active_agent_slot_target_with_status(&self, slot_index: i64) -> ActiveAgentTargetSelectionResult {
        let mut state = self.lock();
        let Some(selected_agent) = find_agent_for_slot_selection(&state, slot_index) else {
            return ActiveAgentTargetSelectionResult::NotFound {
                agent_id: slot_index.to_string().into(),
            };
        };
        if !is_active_lifecycle(selected_agent.lifecycle) {
            return ActiveAgentTargetSelectionResult::Inactive {
                agent: Box::new(copy_agent(&selected_agent)),
            };
        }
        let selected_id = selected_agent.id.clone();
        let snapshot = copy_agent(&selected_agent);
        state.selected_agent_id = Some(selected_id);
        ActiveAgentTargetSelectionResult::Ok(Box::new(snapshot))
    }
}
