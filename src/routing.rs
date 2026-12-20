use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const TOKENS_PER_MILLION: u128 = 1_000_000;
const COMPARISON_SCALE: u128 = 100;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Stage {
    Plan,
    Investigate,
    Implement,
    Review,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Plan => "规划",
            Self::Investigate => "只读调查",
            Self::Implement => "明确实施",
            Self::Review => "独立复核",
        }
    }

    fn threshold(self) -> u64 {
        match self {
            Self::Plan => 85,
            Self::Investigate => 65,
            Self::Implement => 70,
            Self::Review => 85,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub enabled: bool,
    pub input_per_million: u64,
    pub output_per_million: u64,
    pub skills: Vec<Skill>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Skill {
    pub stage: Stage,
    pub quality: u8,
    pub source: String,
    pub passed: u32,
    pub failed: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub stage: Stage,
    pub high_risk: bool,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub budget: Option<u64>,
    pub exclude: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Decision {
    pub chosen: Option<String>,
    pub explanation: String,
}

#[derive(Clone, Debug)]
struct Candidate {
    id: String,
    source: String,
    quality: u8,
    calibrated: u64,
    single_cost: u128,
    comparison_cost: u128,
}

pub fn choose(profiles: &[Profile], request: &Request) -> Decision {
    let mut id_counts = HashMap::new();
    for profile in profiles {
        if !profile.id.trim().is_empty() {
            *id_counts.entry(profile.id.as_str()).or_insert(0usize) += 1;
        }
    }

    let base_threshold = request.stage.threshold();
    let threshold = if request.high_risk {
        base_threshold.max(90)
    } else {
        base_threshold
    };

    let mut candidates = Vec::new();
    let mut eliminated = Vec::new();

    for (index, profile) in profiles.iter().enumerate() {
        let model_name = if profile.id.trim().is_empty() {
            format!("配置 #{}", index + 1)
        } else {
            format!("「{}」", profile.id)
        };
        let mut reasons = Vec::new();

        if profile.id.trim().is_empty() {
            reasons.push("模型 ID 为空".to_owned());
        } else {
            let count = id_counts.get(profile.id.as_str()).copied().unwrap_or(0);
            if count > 1 {
                reasons.push(format!("模型 ID 重复（出现 {count} 次）"));
            }
        }

        if !profile.enabled {
            reasons.push("模型未启用".to_owned());
        }

        if request.exclude.as_deref() == Some(profile.id.as_str()) {
            if request.stage == Stage::Review {
                reasons.push("被排除（同一作者不可自审）".to_owned());
            } else {
                reasons.push("被请求排除".to_owned());
            }
        }

        let matching_skills: Vec<&Skill> = profile
            .skills
            .iter()
            .filter(|skill| skill.stage == request.stage)
            .collect();
        let mut selected_skill = None;

        if matching_skills.is_empty() {
            reasons.push(format!("缺少「{}」阶段技能", request.stage.label()));
        } else if matching_skills.len() > 1 {
            reasons.push(format!(
                "「{}」阶段技能重复（{} 条）",
                request.stage.label(),
                matching_skills.len()
            ));
        } else {
            let skill = matching_skills[0];
            if skill.source.trim().is_empty() {
                reasons.push("技能来源为空".to_owned());
            }

            if !(1..=100).contains(&skill.quality) {
                reasons.push(format!("分数 {} 不在 1..100", skill.quality));
            } else {
                let calibrated = calibrate_quality(skill);
                if calibrated < threshold {
                    reasons.push(format!("校准分 {calibrated} 低于门槛 {threshold}"));
                } else {
                    selected_skill = Some((skill, calibrated));
                }
            }
        }

        let single_cost = match estimate_single_cost(profile, request) {
            Ok(cost) => Some(cost),
            Err(reason) => {
                reasons.push(reason);
                None
            }
        };

        if let (Some(cost), Some(budget)) = (single_cost, request.budget)
            && cost > u128::from(budget)
        {
            reasons.push(format!("单次成本 {cost} 微美元超过预算 {budget} 微美元"));
        }

        let mut comparison_cost = None;
        if let (Some((_, calibrated)), Some(cost)) = (selected_skill, single_cost) {
            match estimate_comparison_cost(cost, calibrated) {
                Ok(value) => comparison_cost = Some(value),
                Err(reason) => reasons.push(reason),
            }
        }

        if reasons.is_empty() {
            if let (Some((skill, calibrated)), Some(single_cost), Some(comparison_cost)) =
                (selected_skill, single_cost, comparison_cost)
            {
                candidates.push(Candidate {
                    id: profile.id.clone(),
                    source: skill.source.trim().to_owned(),
                    quality: skill.quality,
                    calibrated,
                    single_cost,
                    comparison_cost,
                });
            }
        } else {
            eliminated.push(format!("淘汰模型{model_name}：{}。", reasons.join("；")));
        }
    }

    if request.high_risk {
        candidates.sort_by(|left, right| {
            right
                .calibrated
                .cmp(&left.calibrated)
                .then_with(|| left.comparison_cost.cmp(&right.comparison_cost))
                .then_with(|| left.id.cmp(&right.id))
        });
    } else {
        candidates.sort_by(|left, right| {
            left.comparison_cost
                .cmp(&right.comparison_cost)
                .then_with(|| right.calibrated.cmp(&left.calibrated))
                .then_with(|| left.id.cmp(&right.id))
        });
    }

    let risk_text = if request.high_risk {
        "高风险"
    } else {
        "普通"
    };
    let budget_text = match request.budget {
        Some(budget) => format!("{budget} 微美元"),
        None => "未设置".to_owned(),
    };
    let mut lines = vec![format!(
        "步骤：{}；风险：{}；能力门槛：{}；预算：{}。",
        request.stage.label(),
        risk_text,
        threshold,
        budget_text
    )];

    if let Some(first) = candidates.first() {
        let ordering = if request.high_risk {
            "校准分降序、比较成本升序、模型 ID 升序"
        } else {
            "比较成本升序、校准分降序、模型 ID 升序"
        };
        lines.push(format!(
            "入选模型「{}」，来源 {}，原能力分 {}，校准分 {}，单次成本 {} 微美元，比较成本 {} 微美元；按{}排序后位列第一。",
            first.id,
            first.source,
            first.quality,
            first.calibrated,
            first.single_cost,
            first.comparison_cost,
            ordering
        ));
        for candidate in candidates.iter().skip(1) {
            lines.push(format!(
                "合格候选「{}」，来源 {}，原能力分 {}，校准分 {}，单次成本 {} 微美元，比较成本 {} 微美元。",
                candidate.id,
                candidate.source,
                candidate.quality,
                candidate.calibrated,
                candidate.single_cost,
                candidate.comparison_cost
            ));
        }
    } else {
        lines.push("没有可用的合格候选，暂不选择，等待补充或调整配置后再决定。".to_owned());
    }

    lines.extend(eliminated);

    Decision {
        chosen: candidates.first().map(|candidate| candidate.id.clone()),
        explanation: lines.join("\n"),
    }
}

fn calibrate_quality(skill: &Skill) -> u64 {
    let numerator = u64::from(skill.quality) * 10 + 100u64 * u64::from(skill.passed);
    let denominator = 10 + u64::from(skill.passed) + u64::from(skill.failed);
    numerator / denominator
}

fn estimate_single_cost(profile: &Profile, request: &Request) -> Result<u128, String> {
    let input_cost = u128::from(profile.input_per_million)
        .checked_mul(u128::from(request.input_tokens))
        .ok_or_else(|| "输入成本计算溢出，无法表示".to_owned())?;
    let output_cost = u128::from(profile.output_per_million)
        .checked_mul(u128::from(request.output_tokens))
        .ok_or_else(|| "输出成本计算溢出，无法表示".to_owned())?;
    let total = input_cost
        .checked_add(output_cost)
        .ok_or_else(|| "总成本计算溢出，无法表示".to_owned())?;
    Ok(ceil_div(total, TOKENS_PER_MILLION))
}

fn estimate_comparison_cost(single_cost: u128, calibrated: u64) -> Result<u128, String> {
    if calibrated == 0 {
        return Err("校准分为 0，无法计算比较成本".to_owned());
    }
    let scaled = single_cost
        .checked_mul(COMPARISON_SCALE)
        .ok_or_else(|| "比较成本计算溢出，无法表示".to_owned())?;
    Ok(ceil_div(scaled, u128::from(calibrated)))
}

fn ceil_div(numerator: u128, denominator: u128) -> u128 {
    numerator / denominator + u128::from(!numerator.is_multiple_of(denominator))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(stage: Stage, quality: u8) -> Skill {
        Skill {
            stage,
            quality,
            source: "fixture".to_owned(),
            passed: 0,
            failed: 0,
        }
    }

    fn profile(id: &str, stage: Stage, quality: u8, rate: u64) -> Profile {
        Profile {
            id: id.to_owned(),
            enabled: true,
            input_per_million: rate,
            output_per_million: 0,
            skills: vec![skill(stage, quality)],
        }
    }

    fn request(stage: Stage) -> Request {
        Request {
            stage,
            high_risk: false,
            input_tokens: 1_000,
            output_tokens: 0,
            budget: None,
            exclude: None,
        }
    }

    #[test]
    fn stage_labels_match_contract() {
        assert_eq!(Stage::Plan.label(), "规划");
        assert_eq!(Stage::Investigate.label(), "只读调查");
        assert_eq!(Stage::Implement.label(), "明确实施");
        assert_eq!(Stage::Review.label(), "独立复核");
    }

    #[test]
    fn cheap_weak_plan_is_rejected_when_calibration_is_too_low() {
        let weak = profile("weak", Stage::Plan, 60, 0);
        let strong = profile("strong", Stage::Plan, 85, 1_000);

        let decision = choose(&[weak, strong], &request(Stage::Plan));

        assert_eq!(decision.chosen.as_deref(), Some("strong"));
        assert!(decision.explanation.contains("校准分 60 低于门槛 85"));
        assert!(!decision.explanation.contains("原能力分 60 低于门槛"));
        assert_eq!(decision.explanation.lines().count(), 3);
    }

    #[test]
    fn low_prior_plan_can_qualify_with_same_stage_successes() {
        let mut low_prior = profile("low_prior", Stage::Plan, 80, 0);
        low_prior.skills[0].passed = 100;
        let fallback = profile("fallback", Stage::Plan, 90, 1_000_000);

        let decision = choose(&[fallback, low_prior], &request(Stage::Plan));

        assert_eq!(decision.chosen.as_deref(), Some("low_prior"));
        assert!(decision.explanation.contains("原能力分 80"));
        assert!(decision.explanation.contains("校准分 98"));
    }

    #[test]
    fn cheap_qualified_implementer_is_selected() {
        let cheap = profile("cheap", Stage::Implement, 70, 1_000_000);
        let premium = profile("premium", Stage::Implement, 90, 1_500_000);

        let decision = choose(&[premium, cheap], &request(Stage::Implement));

        assert_eq!(decision.chosen.as_deref(), Some("cheap"));
        assert!(decision.explanation.contains("入选模型「cheap」"));
        assert!(decision.explanation.contains("来源 fixture"));
        assert!(decision.explanation.contains("原能力分 70"));
        assert!(decision.explanation.contains("校准分 70"));
        assert!(decision.explanation.contains("单次成本 1000 微美元"));
        assert!(decision.explanation.contains("比较成本 1429 微美元"));
        assert!(decision.explanation.contains("合格候选「premium」"));
        assert!(decision.explanation.contains("比较成本 1667 微美元"));
    }

    #[test]
    fn higher_calibrated_model_can_win_despite_higher_single_cost() {
        let cheap = profile("cheap", Stage::Implement, 70, 1_000_000);
        let calibrated = profile("calibrated", Stage::Implement, 100, 1_400_000);

        let decision = choose(&[cheap, calibrated], &request(Stage::Implement));

        assert_eq!(decision.chosen.as_deref(), Some("calibrated"));
        assert!(decision.explanation.contains("单次成本 1400 微美元"));
        assert!(decision.explanation.contains("比较成本 1400 微美元"));
        assert!(decision.explanation.contains("合格候选「cheap」"));
        assert!(decision.explanation.contains("比较成本 1429 微美元"));
    }

    #[test]
    fn high_risk_prefers_calibrated_score_and_requires_ninety() {
        let cheaper = profile("cheaper", Stage::Implement, 90, 1_000_000);
        let stronger = profile("stronger", Stage::Implement, 100, 1_500_000);
        let mut low_prior = profile("low_prior", Stage::Implement, 89, 0);
        low_prior.skills[0].passed = 1_000;
        let too_low = profile("too_low", Stage::Implement, 89, 0);
        let mut req = request(Stage::Implement);
        req.high_risk = true;

        let decision = choose(&[cheaper, stronger, low_prior, too_low], &req);

        assert_eq!(decision.chosen.as_deref(), Some("stronger"));
        assert!(decision.explanation.contains("风险：高风险"));
        assert!(decision.explanation.contains("合格候选「low_prior」"));
        assert!(decision.explanation.contains("校准分 99"));
        assert!(decision.explanation.contains("校准分 89 低于门槛 90"));
        assert!(!decision.explanation.contains("原能力分 89 低于门槛"));
        assert!(decision.explanation.contains("按校准分降序"));
    }

    #[test]
    fn zero_budget_allows_only_free_candidates() {
        let free = profile("free", Stage::Implement, 70, 0);
        let paid = profile("paid", Stage::Implement, 100, 1_000_000);
        let mut req = request(Stage::Implement);
        req.budget = Some(0);

        let with_free = choose(&[paid.clone(), free], &req);
        assert_eq!(with_free.chosen.as_deref(), Some("free"));
        assert!(with_free.explanation.contains("超过预算 0 微美元"));

        let paid_only = choose(&[paid], &req);
        assert_eq!(paid_only.chosen, None);
        assert!(paid_only.explanation.contains("没有可用的合格候选"));
    }

    #[test]
    fn invalid_profiles_are_each_explained() {
        let mut disabled = profile("disabled", Stage::Implement, 80, 0);
        disabled.enabled = false;
        let missing = Profile {
            id: "missing".to_owned(),
            enabled: true,
            input_per_million: 0,
            output_per_million: 0,
            skills: Vec::new(),
        };
        let mut duplicate_skill = profile("duplicate_skill", Stage::Implement, 80, 0);
        duplicate_skill.skills.push(skill(Stage::Implement, 90));
        let mut empty_source = profile("empty_source", Stage::Implement, 80, 0);
        empty_source.skills[0].source = "   ".to_owned();
        let bad_low = profile("bad_low", Stage::Implement, 0, 0);
        let bad_high = profile("bad_high", Stage::Implement, 101, 0);
        let empty_id = profile("", Stage::Implement, 80, 0);
        let repeat_one = profile("repeat", Stage::Implement, 80, 0);
        let repeat_two = profile("repeat", Stage::Implement, 90, 0);
        let valid = profile("valid", Stage::Implement, 80, 0);

        let decision = choose(
            &[
                disabled,
                missing,
                duplicate_skill,
                empty_source,
                bad_low,
                bad_high,
                empty_id,
                repeat_one,
                repeat_two,
                valid,
            ],
            &request(Stage::Implement),
        );

        assert_eq!(decision.chosen.as_deref(), Some("valid"));
        for expected in [
            "模型 ID 为空",
            "模型 ID 重复（出现 2 次）",
            "模型未启用",
            "缺少「明确实施」阶段技能",
            "「明确实施」阶段技能重复（2 条）",
            "技能来源为空",
            "分数 0 不在 1..100",
            "分数 101 不在 1..100",
        ] {
            assert!(
                decision.explanation.contains(expected),
                "missing explanation: {expected}\n{}",
                decision.explanation
            );
        }
    }

    #[test]
    fn review_excludes_same_author_profile() {
        let author = profile("author", Stage::Review, 100, 0);
        let reviewer = profile("reviewer", Stage::Review, 90, 1_000_000);
        let mut req = request(Stage::Review);
        req.exclude = Some("author".to_owned());

        let decision = choose(&[author, reviewer], &req);

        assert_eq!(decision.chosen.as_deref(), Some("reviewer"));
        assert!(decision.explanation.contains("同一作者不可自审"));
    }

    #[test]
    fn overflowing_cost_is_rejected_as_unrepresentable() {
        let mut overflowing = profile("overflow", Stage::Implement, 80, u64::MAX);
        overflowing.output_per_million = u64::MAX;
        let mut req = request(Stage::Implement);
        req.input_tokens = u64::MAX;
        req.output_tokens = u64::MAX;

        let decision = choose(&[overflowing], &req);

        assert_eq!(decision.chosen, None);
        assert!(decision.explanation.contains("总成本计算溢出，无法表示"));
        assert!(decision.explanation.contains("没有可用的合格候选"));
    }

    #[test]
    fn costs_use_ceiling_division() {
        let mut tiny = profile("tiny", Stage::Implement, 70, 1);
        tiny.output_per_million = 1;
        let mut req = request(Stage::Implement);
        req.input_tokens = 1;
        req.output_tokens = 1;

        let decision = choose(&[tiny], &req);

        assert_eq!(decision.chosen.as_deref(), Some("tiny"));
        assert!(decision.explanation.contains("单次成本 1 微美元"));
        assert!(decision.explanation.contains("比较成本 2 微美元"));
    }

    #[test]
    fn calibration_formula_uses_floor_and_u64() {
        let mut fast_success = skill(Stage::Implement, 70);
        fast_success.passed = 1;
        assert_eq!(calibrate_quality(&fast_success), 72);

        let mut mixed = skill(Stage::Implement, 90);
        mixed.passed = 2;
        mixed.failed = 3;
        assert_eq!(calibrate_quality(&mixed), 73);
    }

    #[test]
    fn equal_scores_and_costs_break_ties_by_id() {
        let beta = profile("beta", Stage::Implement, 75, 1_000_000);
        let alpha = profile("alpha", Stage::Implement, 75, 1_000_000);

        let decision = choose(&[beta, alpha], &request(Stage::Implement));

        assert_eq!(decision.chosen.as_deref(), Some("alpha"));
        assert!(decision.explanation.contains("比较成本 1334 微美元"));
        assert!(decision.explanation.contains("模型 ID 升序"));
    }

    #[test]
    fn ability_is_isolated_by_stage() {
        let mut first = profile("first", Stage::Plan, 90, 0);
        first.skills[0].passed = 1_000;
        first.skills.push(skill(Stage::Implement, 69));
        let mut second = profile("second", Stage::Plan, 69, 0);
        second.skills.push(skill(Stage::Implement, 75));

        let implement = choose(&[first.clone(), second.clone()], &request(Stage::Implement));
        assert_eq!(implement.chosen.as_deref(), Some("second"));
        assert!(implement.explanation.contains("校准分 69 低于门槛 70"));

        let plan = choose(&[first, second], &request(Stage::Plan));
        assert_eq!(plan.chosen.as_deref(), Some("first"));
        assert!(plan.explanation.contains("校准分 69 低于门槛 85"));
    }

    #[test]
    fn extreme_failures_reject_without_zero_division() {
        let mut struggling = profile("struggling", Stage::Implement, 1, 0);
        struggling.skills[0].failed = u32::MAX;

        let decision = choose(&[struggling], &request(Stage::Implement));

        assert_eq!(decision.chosen, None);
        assert!(decision.explanation.contains("校准分 0 低于门槛 70"));
    }

    #[test]
    fn duplicate_other_stage_skills_do_not_affect_matching_stage() {
        let mut mixed = profile("mixed", Stage::Implement, 75, 0);
        mixed.skills.push(skill(Stage::Plan, 90));
        mixed.skills.push(skill(Stage::Plan, 95));

        let decision = choose(&[mixed], &request(Stage::Implement));

        assert_eq!(decision.chosen.as_deref(), Some("mixed"));
    }
}
