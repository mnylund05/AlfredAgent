/// Deployment phase definitions: the 15-phase DAG for cluster provisioning.
///
/// Ported from `alfred-deploy-manager/backend/app/core/phase_definitions.py`.
use std::collections::HashMap;

use std::sync::LazyLock;
use serde::Serialize;

/// A single deployment phase definition.
#[derive(Debug, Clone, Serialize)]
pub struct PhaseDefinition {
    pub number: i32,
    pub name: String,
    pub description: String,
    pub target_nodes: Vec<String>,
    pub dependencies: Vec<i32>,
    pub estimated_duration_minutes: i32,
    pub can_run_parallel: bool,
    /// Phase 2 captures the Docker Swarm join token
    pub captures_swarm_token: bool,
}

/// All 15 deployment phases.
pub static PHASE_DEFINITIONS: LazyLock<HashMap<i32, PhaseDefinition>> = LazyLock::new(|| {
    let phases = vec![
        PhaseDefinition {
            number: 1,
            name: "Pre-Installation".into(),
            description: "Install base packages, configure SSH, prepare nodes".into(),
            target_nodes: vec![
                "alfred-mgmt".into(),
                "alfred-jetson".into(),
                "alfred-speech".into(),
                "alfred-db".into(),
                "alfred-gateway".into(),
                "alfred-ai-functions".into(),
                "alfred-kitchen".into(),
                "alfred-bedroom".into(),
            ],
            dependencies: vec![],
            estimated_duration_minutes: 30,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 2,
            name: "Swarm Manager Init".into(),
            description: "Initialize Docker Swarm on management node".into(),
            target_nodes: vec!["alfred-mgmt".into()],
            dependencies: vec![1],
            estimated_duration_minutes: 45,
            can_run_parallel: false,
            captures_swarm_token: true,
        },
        PhaseDefinition {
            number: 3,
            name: "Jetson Setup".into(),
            description: "Configure Jetson Orin Nano with Ollama and GPU drivers".into(),
            target_nodes: vec!["alfred-jetson".into()],
            dependencies: vec![2],
            estimated_duration_minutes: 60,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 4,
            name: "Speech Setup".into(),
            description: "Configure speech node with Hailo, Whisper, and Piper".into(),
            target_nodes: vec!["alfred-speech".into()],
            dependencies: vec![2],
            estimated_duration_minutes: 45,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 5,
            name: "Database Setup".into(),
            description: "Configure database node with PostgreSQL and ChromaDB".into(),
            target_nodes: vec!["alfred-db".into()],
            dependencies: vec![2],
            estimated_duration_minutes: 30,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 6,
            name: "Search Engine Setup".into(),
            description: "Deploy SearXNG search engine on gateway node".into(),
            target_nodes: vec!["alfred-gateway".into()],
            dependencies: vec![2],
            estimated_duration_minutes: 20,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 7,
            name: "AI Functions Setup".into(),
            description: "Configure AI functions node with Hailo scheduler and bridges".into(),
            target_nodes: vec!["alfred-ai-functions".into()],
            dependencies: vec![2],
            estimated_duration_minutes: 45,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 8,
            name: "Satellite Setup (AI)".into(),
            description: "Configure AI functions node with USB audio and satellite capabilities".into(),
            target_nodes: vec!["alfred-ai-functions".into()],
            dependencies: vec![4, 7],
            estimated_duration_minutes: 20,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 9,
            name: "Satellite Setup".into(),
            description: "Configure kitchen and bedroom satellites with USB audio".into(),
            target_nodes: vec!["alfred-kitchen".into(), "alfred-bedroom".into()],
            dependencies: vec![4],
            estimated_duration_minutes: 20,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 10,
            name: "Stack Deployment".into(),
            description: "Deploy all Docker Swarm stacks to the cluster".into(),
            target_nodes: vec!["alfred-mgmt".into()],
            dependencies: vec![3, 4, 5, 6, 7, 8, 9],
            estimated_duration_minutes: 60,
            can_run_parallel: false,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 11,
            name: "Memory Embedding Pull".into(),
            description: "Pull embedding models on Jetson".into(),
            target_nodes: vec!["alfred-jetson".into()],
            dependencies: vec![10],
            estimated_duration_minutes: 10,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 12,
            name: "Memory DB Setup".into(),
            description: "Initialize memory database schema".into(),
            target_nodes: vec!["alfred-db".into()],
            dependencies: vec![10],
            estimated_duration_minutes: 5,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 13,
            name: "Memory Service Deploy".into(),
            description: "Deploy memory service to AI functions node".into(),
            target_nodes: vec!["alfred-ai-functions".into()],
            dependencies: vec![10],
            estimated_duration_minutes: 5,
            can_run_parallel: true,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 14,
            name: "Memory Stack Deploy".into(),
            description: "Deploy memory-related Docker stacks".into(),
            target_nodes: vec!["alfred-mgmt".into()],
            dependencies: vec![11, 12, 13],
            estimated_duration_minutes: 15,
            can_run_parallel: false,
            captures_swarm_token: false,
        },
        PhaseDefinition {
            number: 15,
            name: "Pipeline Validation".into(),
            description: "Validate end-to-end voice pipeline".into(),
            target_nodes: vec!["alfred-mgmt".into()],
            dependencies: vec![14],
            estimated_duration_minutes: 10,
            can_run_parallel: false,
            captures_swarm_token: false,
        },
    ];

    phases.into_iter().map(|p| (p.number, p)).collect()
});

/// Get a phase definition by number.
pub fn get_phase(number: i32) -> Option<&'static PhaseDefinition> {
    PHASE_DEFINITIONS.get(&number)
}

/// Get all phases sorted by number.
pub fn get_all_phases() -> Vec<&'static PhaseDefinition> {
    let mut phases: Vec<_> = PHASE_DEFINITIONS.values().collect();
    phases.sort_by_key(|p| p.number);
    phases
}

/// Get all recursive dependencies for a phase.
pub fn get_phase_dependencies(number: i32) -> Vec<i32> {
    let mut deps = Vec::new();
    let mut stack = vec![number];
    let mut visited = std::collections::HashSet::new();

    while let Some(current) = stack.pop() {
        if !visited.insert(current) {
            continue;
        }
        if let Some(phase) = PHASE_DEFINITIONS.get(&current) {
            for &dep in &phase.dependencies {
                deps.push(dep);
                stack.push(dep);
            }
        }
    }

    deps.sort();
    deps.dedup();
    deps
}

/// Compute execution order: phases grouped by execution level.
///
/// Phases within the same level can run in parallel.
/// Returns `Vec<Vec<i32>>` where each inner vec is a level.
pub fn get_execution_order() -> Vec<Vec<i32>> {
    let mut levels: Vec<Vec<i32>> = Vec::new();
    let mut assigned: std::collections::HashSet<i32> = std::collections::HashSet::new();
    let all_phases: Vec<i32> = {
        let mut v: Vec<i32> = PHASE_DEFINITIONS.keys().copied().collect();
        v.sort();
        v
    };

    while assigned.len() < all_phases.len() {
        let mut level = Vec::new();

        for &phase_num in &all_phases {
            if assigned.contains(&phase_num) {
                continue;
            }
            if let Some(phase) = PHASE_DEFINITIONS.get(&phase_num) {
                let deps_met = phase.dependencies.iter().all(|d| assigned.contains(d));
                if deps_met {
                    level.push(phase_num);
                }
            }
        }

        if level.is_empty() {
            // Prevent infinite loop on cyclic deps
            break;
        }

        for &p in &level {
            assigned.insert(p);
        }
        levels.push(level);
    }

    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_15_phases_defined() {
        assert_eq!(PHASE_DEFINITIONS.len(), 15);
    }

    #[test]
    fn test_get_phase() {
        let p = get_phase(1).unwrap();
        assert_eq!(p.name, "Pre-Installation");
        assert!(!p.captures_swarm_token);
        assert_eq!(p.target_nodes.len(), 8);

        // Phase 2 captures swarm token
        let p2 = get_phase(2).unwrap();
        assert!(p2.captures_swarm_token);
    }

    #[test]
    fn test_execution_order() {
        let order = get_execution_order();
        assert!(!order.is_empty());

        // Level 0 should be Phase 1 (no deps)
        assert_eq!(order[0], vec![1]);

        // Level 1 should be Phase 2
        assert_eq!(order[1], vec![2]);

        // Level 2 should contain parallel phases 3,4,5,6,7
        let level2 = &order[2];
        assert!(level2.contains(&3));
        assert!(level2.contains(&4));
        assert!(level2.contains(&5));
        assert!(level2.contains(&6));
        assert!(level2.contains(&7));
    }

    #[test]
    fn test_get_phase_dependencies() {
        let deps = get_phase_dependencies(10);
        // Phase 10 depends on 3-9, which depend on 2, which depends on 1
        assert!(deps.contains(&1));
        assert!(deps.contains(&2));
        assert!(deps.contains(&9));
    }

    #[test]
    fn test_all_phases_sorted() {
        let phases = get_all_phases();
        assert_eq!(phases.len(), 15);
        assert_eq!(phases[0].number, 1);
        assert_eq!(phases[14].number, 15);
    }

    #[test]
    fn test_execution_order_covers_all_phases() {
        let order = get_execution_order();
        let mut all_phases_in_order: Vec<i32> = order.into_iter().flatten().collect();
        all_phases_in_order.sort();
        let mut expected: Vec<i32> = (1..=15).collect();
        expected.sort();
        assert_eq!(
            all_phases_in_order, expected,
            "Execution order must contain all 15 phases exactly once"
        );
    }

    #[test]
    fn test_execution_order_respects_dependencies() {
        let order = get_execution_order();
        // Build a map: phase -> level index
        let mut phase_level: HashMap<i32, usize> = HashMap::new();
        for (level_idx, level) in order.iter().enumerate() {
            for &phase_num in level {
                phase_level.insert(phase_num, level_idx);
            }
        }

        // Every phase's dependencies must be in an earlier level
        for (&phase_num, phase_def) in PHASE_DEFINITIONS.iter() {
            let my_level = phase_level[&phase_num];
            for &dep in &phase_def.dependencies {
                let dep_level = phase_level[&dep];
                assert!(
                    dep_level < my_level,
                    "Phase {phase_num} (level {my_level}) depends on phase {dep} (level {dep_level}), \
                     but dependency is not in an earlier level"
                );
            }
        }
    }

    #[test]
    fn test_execution_order_phase_1_is_first() {
        let order = get_execution_order();
        assert!(
            order[0].contains(&1),
            "Phase 1 must be in the first execution level"
        );
        assert!(
            !order[0].contains(&2),
            "Phase 2 depends on 1 and must not be in the first level"
        );
    }

    #[test]
    fn test_execution_order_phase_15_is_last() {
        let order = get_execution_order();
        let last_level = order.last().unwrap();
        assert!(
            last_level.contains(&15),
            "Phase 15 must be in the last execution level"
        );
    }

    #[test]
    fn test_phase_2_captures_swarm_token() {
        // Exactly one phase should capture the swarm token
        let capturing: Vec<_> = PHASE_DEFINITIONS
            .values()
            .filter(|p| p.captures_swarm_token)
            .collect();
        assert_eq!(
            capturing.len(),
            1,
            "Exactly one phase should capture swarm token"
        );
        assert_eq!(
            capturing[0].number, 2,
            "Phase 2 should be the one capturing swarm token"
        );
    }

    #[test]
    fn test_phases_3_through_7_depend_on_phase_2() {
        for phase_num in 3..=7 {
            let phase = get_phase(phase_num).unwrap();
            assert!(
                phase.dependencies.contains(&2),
                "Phase {phase_num} should depend on phase 2 (swarm init)"
            );
        }
    }

    #[test]
    fn test_phase_10_depends_on_all_setup_phases() {
        let phase10 = get_phase(10).unwrap();
        for dep in &[3, 4, 5, 6, 7, 8, 9] {
            assert!(
                phase10.dependencies.contains(dep),
                "Phase 10 should depend on phase {dep}"
            );
        }
    }

    #[test]
    fn test_no_cyclic_dependencies() {
        // The execution order computation would loop forever with cycles,
        // but it has a safety break. Verify all 15 phases are assigned.
        let order = get_execution_order();
        let total: usize = order.iter().map(|level| level.len()).sum();
        assert_eq!(total, 15, "All 15 phases must be assigned to a level (no cycles)");
    }
}
