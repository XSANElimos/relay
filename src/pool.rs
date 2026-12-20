use crate::routing::{self, Decision, Profile, Request, Skill, Stage};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

const SAMPLE_WINDOW: usize = 20;
const RECENT_WINDOW: usize = 5;
const REGULAR_MIN_SAMPLES: usize = 3;
const STRICT_MIN_SAMPLES: usize = 5;
const TRIAL_CYCLE: usize = 5;
const TRIAL_PHASE: usize = 4;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub enabled: bool,
    pub input_per_million: Option<u64>,
    pub output_per_million: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sample {
    pub run: u64,
    pub model: String,
    pub stage: Stage,
    pub passed: bool,
}

struct ModelFacts {
    id: String,
    label: String,
    base_reasons: Vec<String>,
    regular_candidate: bool,
    trial_candidate: bool,
    sample_count: usize,
    sample_note: Option<String>,
}

struct TrialCandidate {
    sample_count: usize,
    profile: Profile,
}

struct TrialChoice {
    id: String,
    sample_count: usize,
}

struct TrialAttempt {
    sample_count: usize,
    chosen: Option<String>,
    explanation: String,
}

struct TrialSelection {
    selected: Option<TrialChoice>,
    attempts: Vec<TrialAttempt>,
}

pub fn load(dir: &Path) -> Result<Vec<Model>, String> {
    let path = dir.join("models.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("无法读取模型池 {}：{}", path.display(), error)),
    };
    serde_json::from_slice::<Vec<Model>>(&bytes)
        .map_err(|error| format!("模型池 {} 内容无效：{}", path.display(), error))
}

pub fn recommend(models: &[Model], samples: &[Sample], req: &Request) -> Decision {
    let mut seen_runs = HashSet::new();
    let mut histories: HashMap<String, Vec<bool>> = HashMap::new();
    let mut stage_run_count = 0usize;

    for sample in samples {
        if !seen_runs.insert(sample.run) {
            continue;
        }
        if sample.stage != req.stage {
            continue;
        }
        stage_run_count += 1;
        let history = histories.entry(sample.model.clone()).or_default();
        if history.len() == SAMPLE_WINDOW {
            history.remove(0);
        }
        history.push(sample.passed);
    }

    let mut id_counts: HashMap<&str, usize> = HashMap::new();
    for model in models {
        if !model.id.trim().is_empty() {
            *id_counts.entry(model.id.as_str()).or_insert(0) += 1;
        }
    }

    let trial_scope = !req.high_risk && matches!(req.stage, Stage::Investigate | Stage::Implement);
    let strict_samples = req.high_risk || matches!(req.stage, Stage::Plan | Stage::Review);
    let regular_minimum = if strict_samples {
        STRICT_MIN_SAMPLES
    } else {
        REGULAR_MIN_SAMPLES
    };
    let periodic_trial = stage_run_count % TRIAL_CYCLE == TRIAL_PHASE;

    let mut facts = Vec::with_capacity(models.len());
    let mut regular_profiles = Vec::new();
    let mut trial_candidates = Vec::new();

    for (index, model) in models.iter().enumerate() {
        let label = if model.id.trim().is_empty() {
            format!("模型 #{}（空 ID）", index + 1)
        } else {
            format!("模型 #{}「{}」", index + 1, model.id)
        };
        let mut reasons = Vec::new();

        if model.id.trim().is_empty() {
            reasons.push("完整模型 ID 为空".to_owned());
        } else {
            let count = id_counts.get(model.id.as_str()).copied().unwrap_or(0);
            if count > 1 {
                reasons.push(format!("完整模型 ID 重复（出现 {count} 次）"));
            }
        }

        if !model.enabled {
            reasons.push("模型已禁用".to_owned());
        }

        match (model.input_per_million, model.output_per_million) {
            (None, None) => reasons.push("输入和输出单价缺失或未知".to_owned()),
            (None, Some(_)) => reasons.push("输入单价缺失或未知".to_owned()),
            (Some(_), None) => reasons.push("输出单价缺失或未知".to_owned()),
            (Some(_), Some(_)) => {}
        }

        if req.exclude.as_deref() == Some(model.id.as_str()) {
            reasons.push("被请求排除".to_owned());
        }

        if !reasons.is_empty() {
            facts.push(ModelFacts {
                id: model.id.clone(),
                label,
                base_reasons: reasons,
                regular_candidate: false,
                trial_candidate: false,
                sample_count: 0,
                sample_note: None,
            });
            continue;
        }

        let input_per_million = model
            .input_per_million
            .expect("validated models must have an input price");
        let output_per_million = model
            .output_per_million
            .expect("validated models must have an output price");
        let history = histories.get(&model.id).map(Vec::as_slice).unwrap_or(&[]);
        let sample_count = history.len();
        let passed = history.iter().filter(|&&value| value).count();
        let failed = sample_count - passed;

        if sample_count >= regular_minimum {
            let profile = build_regular_profile(
                model,
                req.stage,
                history,
                input_per_million,
                output_per_million,
            );
            regular_profiles.push(profile);
            facts.push(ModelFacts {
                id: model.id.clone(),
                label,
                base_reasons: Vec::new(),
                regular_candidate: true,
                trial_candidate: false,
                sample_count,
                sample_note: None,
            });
        } else if trial_scope && sample_count < REGULAR_MIN_SAMPLES && failed == 0 {
            let profile = build_trial_profile(
                model,
                req.stage,
                sample_count,
                input_per_million,
                output_per_million,
            );
            trial_candidates.push(TrialCandidate {
                sample_count,
                profile,
            });
            facts.push(ModelFacts {
                id: model.id.clone(),
                label,
                base_reasons: Vec::new(),
                regular_candidate: false,
                trial_candidate: true,
                sample_count,
                sample_note: None,
            });
        } else {
            let sample_note = insufficient_sample_reason(req, sample_count, failed, trial_scope);
            facts.push(ModelFacts {
                id: model.id.clone(),
                label,
                base_reasons: Vec::new(),
                regular_candidate: false,
                trial_candidate: false,
                sample_count,
                sample_note: Some(sample_note),
            });
        }
    }

    let regular_decision = routing::choose(&regular_profiles, req);
    let has_regular = regular_decision.chosen.is_some();
    let try_trial = trial_scope && !trial_candidates.is_empty() && (!has_regular || periodic_trial);
    let trial_selection = if try_trial {
        Some(choose_trial_candidates(&trial_candidates, req))
    } else {
        None
    };
    let trial_choice = trial_selection
        .as_ref()
        .and_then(|selection| selection.selected.as_ref());
    let final_chosen = trial_choice
        .map(|choice| choice.id.clone())
        .or_else(|| regular_decision.chosen.clone());

    let mut lines = Vec::new();
    lines.push(format!(
        "同阶段全局不同 run 样本数：{stage_run_count}；每第5次机会条件（% 5 == 4）{}。",
        if periodic_trial {
            "已满足"
        } else {
            "未满足"
        }
    ));

    if let Some(choice) = trial_choice {
        let assumed_quality = trial_assumed_quality(req.stage);
        let trigger = match (periodic_trial, has_regular) {
            (true, true) => "本次达到每第5次同阶段机会",
            (true, false) => "当前无合格常规模型且达到每第5次同阶段机会",
            (false, false) => "当前无合格常规模型",
            (false, true) => "满足试用触发条件",
        };
        lines.push(format!(
            "{trigger}，推荐试用候选「{}」（同阶段有效样本 {} 条）；标记为「试用候选，需人工验收」。采用假设分 {assumed_quality}（非实绩），仅借用 routing::choose 计算试用比较成本并执行预算过滤，不能视为实际能力或业绩；系统不会自动发请求或自动试用。",
            choice.id, choice.sample_count
        ));
    }

    if let Some(regular_id) = regular_decision.chosen.as_deref() {
        if trial_choice.is_some() {
            lines.push(format!(
                "常规首选「{regular_id}」未最终入选，本次按试用规则优先。"
            ));
        } else if try_trial {
            lines.push(format!(
                "已尝试试用候选，但均未通过成本、溢出或预算过滤，回退常规候选「{regular_id}」。"
            ));
        } else if periodic_trial && trial_scope && trial_candidates.is_empty() {
            lines.push(format!(
                "已到每第5次同阶段机会，但当前没有样本不足且无失败的可用试用候选，沿用常规候选「{regular_id}」。"
            ));
        } else {
            lines.push(format!("本次推荐常规候选「{regular_id}」。"));
        }
    } else if final_chosen.is_none() {
        lines.push("本次没有可推荐模型。".to_owned());
        if try_trial {
            lines.push("已尝试试用候选，但均未通过成本、溢出或预算过滤。".to_owned());
        } else if periodic_trial && trial_scope && trial_candidates.is_empty() {
            lines.push("已到每第5次同阶段机会，但当前没有可用试用候选。".to_owned());
        }
        lines.push(
            "没有合格模型且不满足试用条件；需要补充同阶段独立校验样本，不能因候选不足退回弱模型。"
                .to_owned(),
        );
    }

    lines.push("常规候选比较（调用 routing::choose）：".to_owned());
    if regular_profiles.is_empty() {
        lines.push("当前没有达到同阶段样本门槛的常规候选。".to_owned());
    } else {
        lines.push(regular_decision.explanation.clone());
    }

    if let Some(selection) = &trial_selection {
        let assumed_quality = trial_assumed_quality(req.stage);
        for attempt in &selection.attempts {
            if attempt.chosen.is_some() {
                lines.push(format!(
                    "试用候选比较（样本数 {}，假设分 {assumed_quality} 非实绩，仅计算比较成本与预算过滤）：",
                    attempt.sample_count
                ));
            } else {
                lines.push(format!(
                    "更少样本试用组（样本数 {}，假设分 {assumed_quality} 非实绩）未通过成本、溢出或预算过滤：",
                    attempt.sample_count
                ));
            }
            lines.push(attempt.explanation.clone());
        }
    }

    let final_trial = trial_choice;
    let final_chosen_id = final_chosen.as_deref();
    let selected_trial_count = final_trial.map(|choice| choice.sample_count);

    for fact in &facts {
        if !fact.base_reasons.is_empty() {
            lines.push(format!(
                "{}未入选：{}。",
                fact.label,
                fact.base_reasons.join("；")
            ));
            continue;
        }

        if fact.regular_candidate {
            if final_trial.is_none() && final_chosen_id == Some(fact.id.as_str()) {
                continue;
            }
            if regular_decision.chosen.as_deref() == Some(fact.id.as_str()) && final_trial.is_some()
            {
                lines.push(format!(
                    "{}未入选：本次按每第5次同阶段机会或试用回退规则未最终采用常规首选，详见上方常规与试用比较。",
                    fact.label
                ));
            } else {
                lines.push(format!(
                    "{}未入选：本次未成为最终推荐；常规能力、成本、预算与排序限制见上方常规候选 choose 说明。",
                    fact.label
                ));
            }
            continue;
        }

        if fact.trial_candidate {
            if final_trial.is_some() && final_chosen_id == Some(fact.id.as_str()) {
                continue;
            }
            let reason = if !try_trial {
                format!(
                    "同阶段有效样本仅 {} 条且无失败（不足常规3条）；本次已有合格常规模型且未达到每第5次同阶段机会，未启用试用",
                    fact.sample_count
                )
            } else if let Some(selected_count) = selected_trial_count {
                if fact.sample_count > selected_count {
                    format!(
                        "同阶段样本 {} 条，多于优先试用候选的 {} 条（试用先按样本少优先）",
                        fact.sample_count, selected_count
                    )
                } else if fact.sample_count == selected_count {
                    "同一样本数下未通过成本或预算过滤，或按比较成本与完整 ID 排序未列第一，详见上方试用 choose 说明".to_owned()
                } else {
                    "同阶段样本更少，但所在试用组未通过成本、溢出或预算过滤，详见上方试用 choose 说明".to_owned()
                }
            } else {
                "同阶段未满3条且无失败，但所在试用组未通过成本、溢出或预算过滤，详见上方试用 choose 说明".to_owned()
            };
            lines.push(format!("{}未入选：{}。", fact.label, reason));
            continue;
        }

        if let Some(note) = &fact.sample_note {
            lines.push(format!("{}未入选：{}。", fact.label, note));
        }
    }

    Decision {
        chosen: final_chosen,
        explanation: lines.join("\n"),
    }
}

fn build_regular_profile(
    model: &Model,
    stage: Stage,
    history: &[bool],
    input_per_million: u64,
    output_per_million: u64,
) -> Profile {
    let sample_count = history.len();
    let passed = history.iter().filter(|&&value| value).count();
    let failed = sample_count - passed;
    let recent_count = sample_count.min(RECENT_WINDOW);
    let recent_passed = if recent_count == 0 {
        0
    } else {
        history[sample_count - recent_count..]
            .iter()
            .filter(|&&value| value)
            .count()
    };
    let quality = if recent_count == 0 {
        1
    } else {
        (recent_passed * 100 / recent_count).max(1) as u8
    };
    let source = format!(
        "同阶段独立校验：窗口 {sample_count} 条（最多 {SAMPLE_WINDOW} 条），通过 {passed}/{sample_count}、失败 {failed}；近期窗口 {recent_count} 项，近期通过 {recent_passed}/{recent_count}。"
    );

    Profile {
        id: model.id.clone(),
        enabled: true,
        input_per_million,
        output_per_million,
        skills: vec![Skill {
            stage,
            quality,
            source,
            passed: passed as u32,
            failed: failed as u32,
        }],
    }
}

fn build_trial_profile(
    model: &Model,
    stage: Stage,
    sample_count: usize,
    input_per_million: u64,
    output_per_million: u64,
) -> Profile {
    let assumed_quality = trial_assumed_quality(stage);
    let source = format!(
        "试用候选，需人工验收：同阶段有效样本 {sample_count} 条且无失败（不足3条）；假设分 {assumed_quality}（非实绩），仅用于借用 routing::choose 计算试用比较成本和预算过滤。"
    );

    Profile {
        id: model.id.clone(),
        enabled: true,
        input_per_million,
        output_per_million,
        skills: vec![Skill {
            stage,
            quality: assumed_quality,
            source,
            passed: 0,
            failed: 0,
        }],
    }
}

fn trial_assumed_quality(stage: Stage) -> u8 {
    match stage {
        Stage::Investigate => 65,
        Stage::Implement => 70,
        Stage::Plan | Stage::Review => {
            unreachable!("trial candidates are limited to investigate and implement")
        }
    }
}

fn insufficient_sample_reason(
    req: &Request,
    sample_count: usize,
    failed: usize,
    trial_scope: bool,
) -> String {
    if trial_scope {
        return format!(
            "同阶段有效样本仅 {sample_count} 条且已有 {failed} 条失败，不满足常规 {REGULAR_MIN_SAMPLES} 条门槛，也不满足未满3条且无失败的试用条件"
        );
    }

    let scope = match (req.high_risk, req.stage) {
        (true, Stage::Plan | Stage::Review) => format!("高风险{}", req.stage.label()),
        (true, _) => "高风险".to_owned(),
        (false, _) => req.stage.label().to_owned(),
    };
    let failure_note = if failed == 0 {
        String::new()
    } else {
        format!("（其中失败 {failed} 条）")
    };

    format!(
        "{scope}要求至少 {STRICT_MIN_SAMPLES} 条同阶段有效样本用于真实工作，当前仅 {sample_count} 条{failure_note}；试用仅限低风险调查/实施中不足3条且无失败的模型，当前不适用"
    )
}

fn choose_trial_candidates(candidates: &[TrialCandidate], req: &Request) -> TrialSelection {
    let mut groups: BTreeMap<usize, Vec<Profile>> = BTreeMap::new();
    for candidate in candidates {
        groups
            .entry(candidate.sample_count)
            .or_default()
            .push(candidate.profile.clone());
    }

    let mut attempts = Vec::new();
    for (sample_count, profiles) in groups {
        let decision = routing::choose(&profiles, req);
        let chosen = decision.chosen.clone();
        let explanation = make_trial_explanation_readable(&decision.explanation);
        attempts.push(TrialAttempt {
            sample_count,
            chosen: chosen.clone(),
            explanation,
        });
        if let Some(id) = chosen {
            return TrialSelection {
                selected: Some(TrialChoice { id, sample_count }),
                attempts,
            };
        }
    }

    TrialSelection {
        selected: None,
        attempts,
    }
}

fn make_trial_explanation_readable(explanation: &str) -> String {
    explanation
        .replace("原能力分", "假设分（非实绩）")
        .replace("校准分", "假设比较分（非实绩）")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let unique = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock should be after the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "relay-pool-{}-{nanos}-{unique}-{label}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create isolated pool directory");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn model(id: &str, input: u64, output: u64) -> Model {
        Model {
            id: id.to_owned(),
            enabled: true,
            input_per_million: Some(input),
            output_per_million: Some(output),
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

    fn sample(run: u64, model: &str, stage: Stage, passed: bool) -> Sample {
        Sample {
            run,
            model: model.to_owned(),
            stage,
            passed,
        }
    }

    fn append_samples(
        samples: &mut Vec<Sample>,
        first_run: u64,
        model_id: &str,
        stage: Stage,
        outcomes: &[bool],
    ) {
        for (offset, passed) in outcomes.iter().copied().enumerate() {
            samples.push(sample(first_run + offset as u64, model_id, stage, passed));
        }
    }

    #[test]
    fn load_reads_missing_valid_and_bad_files_without_overwriting() {
        let temp = TempDir::new("load");
        let path = temp.path.join("models.json");

        assert!(load(&temp.path).unwrap().is_empty());
        assert!(!path.exists());

        let initial = r#"[
            {"id":"vendor/one@v1","enabled":true,"input_per_million":0,"output_per_million":125},
            {"id":"vendor/two@v1","enabled":false,"input_per_million":null,"output_per_million":null}
        ]"#;
        fs::write(&path, initial).unwrap();
        let loaded = load(&temp.path).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].id, "vendor/one@v1");
        assert_eq!(loaded[0].input_per_million, Some(0));
        assert_eq!(loaded[1].input_per_million, None);
        assert_eq!(fs::read_to_string(&path).unwrap(), initial);

        let reloaded_source = r#"[
            {"id":"vendor/three@v2","enabled":true,"input_per_million":5,"output_per_million":null}
        ]"#;
        fs::write(&path, reloaded_source).unwrap();
        let reloaded = load(&temp.path).unwrap();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].id, "vendor/three@v2");
        assert_eq!(reloaded[0].output_per_million, None);

        let invalid = r#"{"id":"not-an-array"}"#;
        fs::write(&path, invalid).unwrap();
        assert!(load(&temp.path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }

    #[test]
    fn recommend_uses_current_pool_without_caching() {
        let stage = Stage::Implement;
        let first = model("vendor/first@v1", 1_000_000, 0);
        let second = model("vendor/second@v1", 2_000_000, 0);
        let mut samples = Vec::new();
        append_samples(&mut samples, 1, &first.id, stage, &[true, true, true]);
        append_samples(&mut samples, 4, &second.id, stage, &[true, true, true]);
        let req = request(stage);

        let both = recommend(&[first.clone(), second.clone()], &samples, &req);
        assert_eq!(both.chosen.as_deref(), Some(first.id.as_str()));

        let second_only = recommend(std::slice::from_ref(&second), &samples, &req);
        assert_eq!(second_only.chosen.as_deref(), Some(second.id.as_str()));

        let empty = recommend(&[], &samples, &req);
        assert_eq!(empty.chosen, None);
        assert!(empty.explanation.contains("需要补充同阶段独立校验样本"));
    }

    #[test]
    fn invalid_models_are_all_explained_before_selection() {
        let stage = Stage::Implement;
        let mut disabled = model("vendor/disabled@v1", 0, 0);
        disabled.enabled = false;
        let missing_input = Model {
            id: "vendor/missing-input@v1".to_owned(),
            enabled: true,
            input_per_million: None,
            output_per_million: Some(500),
        };
        let missing_output = Model {
            id: "vendor/missing-output@v1".to_owned(),
            enabled: true,
            input_per_million: Some(500),
            output_per_million: None,
        };
        let duplicate_a = model("vendor/duplicate@v1", 0, 0);
        let duplicate_b = model("vendor/duplicate@v1", 0, 0);
        let empty_id = model("", 0, 0);
        let excluded = model("vendor/excluded@v1", 0, 0);
        let valid = model("vendor/valid@v1", 0, 0);

        let mut samples = Vec::new();
        append_samples(&mut samples, 1, &disabled.id, stage, &[true, true, true]);
        append_samples(
            &mut samples,
            4,
            &missing_input.id,
            stage,
            &[true, true, true],
        );
        append_samples(
            &mut samples,
            7,
            &missing_output.id,
            stage,
            &[true, true, true],
        );
        append_samples(
            &mut samples,
            10,
            &duplicate_a.id,
            stage,
            &[true, true, true],
        );
        append_samples(&mut samples, 13, "", stage, &[true, true, true]);
        append_samples(&mut samples, 16, &excluded.id, stage, &[true, true, true]);
        append_samples(&mut samples, 19, &valid.id, stage, &[true, true, true]);

        let mut req = request(stage);
        req.exclude = Some(excluded.id.clone());
        let decision = recommend(
            &[
                disabled,
                missing_input,
                missing_output,
                duplicate_a,
                duplicate_b,
                empty_id,
                excluded,
                valid,
            ],
            &samples,
            &req,
        );

        assert_eq!(decision.chosen.as_deref(), Some("vendor/valid@v1"));
        for expected in [
            "模型已禁用",
            "输入单价缺失或未知",
            "输出单价缺失或未知",
            "完整模型 ID 重复（出现 2 次）",
            "完整模型 ID 为空",
            "被请求排除",
            "模型 #1「vendor/disabled@v1」未入选",
            "模型 #4「vendor/duplicate@v1」未入选",
        ] {
            assert!(
                decision.explanation.contains(expected),
                "missing explanation: {expected}\n{}",
                decision.explanation
            );
        }
    }

    #[test]
    fn free_price_is_valid_but_missing_price_is_not_treated_as_zero() {
        let stage = Stage::Implement;
        let free = model("vendor/free@v1", 0, 0);
        let paid = model("vendor/paid@v1", 1_000_000, 0);
        let mut samples = Vec::new();
        append_samples(&mut samples, 1, &free.id, stage, &[true, true, true]);
        append_samples(&mut samples, 4, &paid.id, stage, &[true, true, true]);
        let mut req = request(stage);
        req.budget = Some(0);

        let decision = recommend(&[free.clone(), paid.clone()], &samples, &req);
        assert_eq!(decision.chosen.as_deref(), Some(free.id.as_str()));
        assert!(decision.explanation.contains("vendor/paid@v1"));
        assert!(decision.explanation.contains("超过预算 0 微美元"));

        let mut unknown_price = free;
        unknown_price.input_per_million = None;
        let blocked = recommend(&[unknown_price, paid], &samples, &req);
        assert_eq!(blocked.chosen, None);
        assert!(blocked.explanation.contains("输入单价缺失或未知"));
        assert!(blocked.explanation.contains("需要补充同阶段独立校验样本"));
    }

    #[test]
    fn failed_sample_disqualifies_trial_and_prevents_weak_fallback() {
        let stage = Stage::Implement;
        let good = model("vendor/good@v1", 1_000_000, 0);
        let failed = model("vendor/failed@v1", 0, 0);
        let mut samples = Vec::new();
        append_samples(&mut samples, 1, &good.id, stage, &[true, true]);
        append_samples(&mut samples, 3, &failed.id, stage, &[true, false]);
        let req = request(stage);

        let decision = recommend(&[good.clone(), failed.clone()], &samples, &req);
        assert_eq!(decision.chosen.as_deref(), Some(good.id.as_str()));
        assert!(
            decision
                .explanation
                .contains("标记为「试用候选，需人工验收」")
        );
        assert!(decision.explanation.contains("已有 1 条失败"));

        let blocked = recommend(std::slice::from_ref(&failed), &samples, &req);
        assert_eq!(blocked.chosen, None);
        assert!(
            blocked
                .explanation
                .contains("不满足未满3条且无失败的试用条件")
        );
        assert!(blocked.explanation.contains("不能因候选不足退回弱模型"));

        let mut three_samples = Vec::new();
        append_samples(
            &mut three_samples,
            10,
            &failed.id,
            stage,
            &[true, true, false],
        );
        let still_blocked = recommend(std::slice::from_ref(&failed), &three_samples, &req);
        assert_eq!(still_blocked.chosen, None);
        assert!(
            !still_blocked
                .explanation
                .contains("标记为「试用候选，需人工验收」")
        );
        assert!(still_blocked.explanation.contains("低于门槛 70"));
    }

    #[test]
    fn strict_stages_and_high_risk_require_five_real_samples() {
        let model_id = "vendor/strict@v1";
        let strict_model = model(model_id, 1_000_000, 0);

        let mut high_risk_samples = Vec::new();
        append_samples(
            &mut high_risk_samples,
            1,
            model_id,
            Stage::Investigate,
            &[true, true, true, true],
        );
        let mut high_req = request(Stage::Investigate);
        high_req.high_risk = true;
        let blocked = recommend(
            std::slice::from_ref(&strict_model),
            &high_risk_samples,
            &high_req,
        );
        assert_eq!(blocked.chosen, None);
        assert!(blocked.explanation.contains("高风险要求至少 5 条"));
        assert!(
            !blocked
                .explanation
                .contains("标记为「试用候选，需人工验收」")
        );

        high_risk_samples.push(sample(5, model_id, Stage::Investigate, true));
        let allowed = recommend(
            std::slice::from_ref(&strict_model),
            &high_risk_samples,
            &high_req,
        );
        assert_eq!(allowed.chosen.as_deref(), Some(model_id));

        for (stage, stage_name) in [(Stage::Plan, "规划"), (Stage::Review, "独立复核")] {
            let mut samples = Vec::new();
            append_samples(&mut samples, 10, model_id, stage, &[true; 4]);
            let req = request(stage);
            let blocked = recommend(std::slice::from_ref(&strict_model), &samples, &req);
            assert_eq!(blocked.chosen, None);
            let expected = format!("{stage_name}要求至少 5 条");
            assert!(
                blocked.explanation.contains(expected.as_str()),
                "{}",
                blocked.explanation
            );
            assert!(
                !blocked
                    .explanation
                    .contains("标记为「试用候选，需人工验收」")
            );

            samples.push(sample(14, model_id, stage, true));
            let allowed = recommend(std::slice::from_ref(&strict_model), &samples, &req);
            assert_eq!(allowed.chosen.as_deref(), Some(model_id));
        }

        let mut investigate_samples = Vec::new();
        append_samples(
            &mut investigate_samples,
            20,
            model_id,
            Stage::Investigate,
            &[true; 4],
        );
        let investigate = recommend(
            std::slice::from_ref(&strict_model),
            &investigate_samples,
            &request(Stage::Investigate),
        );
        assert_eq!(investigate.chosen.as_deref(), Some(model_id));
        assert!(investigate.explanation.contains("沿用常规候选"));
    }

    #[test]
    fn new_version_does_not_inherit_samples() {
        let stage = Stage::Implement;
        let old = model("vendor/model@v1", 1_000_000, 0);
        let new = model("vendor/model@v2", 0, 0);
        let mut samples = Vec::new();
        append_samples(
            &mut samples,
            1,
            &old.id,
            stage,
            &[true, true, true, true, true],
        );

        let decision = recommend(&[new, old.clone()], &samples, &request(stage));
        assert_eq!(decision.chosen.as_deref(), Some(old.id.as_str()));
        assert!(
            decision
                .explanation
                .contains("「vendor/model@v2」未入选：同阶段有效样本仅 0 条")
        );
    }

    #[test]
    fn stage_statistics_are_isolated() {
        let implement_model = model("vendor/implement@v1", 0, 0);
        let investigate_model = model("vendor/investigate@v1", 1_000_000, 0);
        let mut samples = Vec::new();
        append_samples(
            &mut samples,
            1,
            &implement_model.id,
            Stage::Implement,
            &[true, true, true],
        );
        append_samples(
            &mut samples,
            4,
            &investigate_model.id,
            Stage::Investigate,
            &[true, true, true],
        );

        let decision = recommend(
            &[implement_model, investigate_model.clone()],
            &samples,
            &request(Stage::Investigate),
        );
        assert_eq!(
            decision.chosen.as_deref(),
            Some(investigate_model.id.as_str())
        );
        assert!(
            decision
                .explanation
                .contains("「vendor/implement@v1」未入选：同阶段有效样本仅 0 条")
        );
    }

    #[test]
    fn recent_regression_changes_quality_within_same_twenty_sample_window() {
        let stage = Stage::Implement;
        let regressed = model("vendor/regressed@v1", 1_000_000, 0);
        let improved = model("vendor/improved@v1", 1_000_000, 0);
        let mut samples = Vec::new();
        append_samples(
            &mut samples,
            1,
            &regressed.id,
            stage,
            &[
                true, true, true, true, true, true, true, true, true, true, true, true, true, true,
                true, false, false, false, false, false,
            ],
        );
        append_samples(
            &mut samples,
            21,
            &improved.id,
            stage,
            &[
                false, false, false, false, false, true, true, true, true, true, true, true, true,
                true, true, true, true, true, true, true,
            ],
        );

        let decision = recommend(
            &[regressed.clone(), improved.clone()],
            &samples,
            &request(stage),
        );
        assert_eq!(decision.chosen.as_deref(), Some(improved.id.as_str()));
        assert!(decision.explanation.contains("近期通过 5/5"));
        assert!(decision.explanation.contains("窗口 20 条"));
        assert!(decision.explanation.contains("通过 15/20、失败 5"));
        assert!(decision.explanation.contains("校准分 50 低于门槛 70"));
    }

    #[test]
    fn only_the_latest_twenty_samples_are_kept() {
        let stage = Stage::Implement;
        let candidate = model("vendor/window@v1", 1_000_000, 0);
        let mut samples = Vec::new();
        append_samples(
            &mut samples,
            1,
            &candidate.id,
            stage,
            &[
                false, false, false, false, false, true, true, true, true, true, true, true, true,
                true, true, true, true, true, true, true, true, true, true, true, true,
            ],
        );

        let decision = recommend(std::slice::from_ref(&candidate), &samples, &request(stage));
        assert_eq!(decision.chosen.as_deref(), Some(candidate.id.as_str()));
        assert!(decision.explanation.contains("窗口 20 条"));
        assert!(decision.explanation.contains("通过 20/20、失败 0"));
        assert!(!decision.explanation.contains("窗口 25 条"));
    }

    #[test]
    fn duplicate_run_uses_first_receipt_once_globally() {
        let stage = Stage::Implement;
        let first = model("vendor/a@v1", 0, 0);
        let second = model("vendor/b@v1", 1_000_000, 0);
        let mut samples = Vec::new();
        append_samples(&mut samples, 1, &first.id, stage, &[true, true, true]);
        append_samples(&mut samples, 4, &second.id, stage, &[true, true]);
        samples.push(sample(2, &second.id, stage, true));
        samples.push(sample(1, &first.id, stage, false));

        let decision = recommend(&[first.clone(), second.clone()], &samples, &request(stage));
        assert_eq!(decision.chosen.as_deref(), Some(first.id.as_str()));
        assert!(decision.explanation.contains("窗口 3 条"));
        assert!(
            decision
                .explanation
                .contains("「vendor/b@v1」未入选：同阶段有效样本仅 2 条且无失败")
        );
    }

    #[test]
    fn duplicate_run_is_global_across_stages() {
        let mut samples = vec![
            sample(100, "vendor/other@v1", Stage::Implement, true),
            sample(100, "vendor/target@v1", Stage::Investigate, true),
            sample(101, "vendor/target@v1", Stage::Investigate, true),
            sample(102, "vendor/target@v1", Stage::Investigate, true),
        ];
        let target = model("vendor/target@v1", 1_000_000, 0);

        let decision = recommend(
            std::slice::from_ref(&target),
            &samples,
            &request(Stage::Investigate),
        );
        assert_eq!(decision.chosen.as_deref(), Some(target.id.as_str()));
        assert!(decision.explanation.contains("同阶段有效样本 2 条"));
        assert!(
            decision
                .explanation
                .contains("标记为「试用候选，需人工验收」")
        );

        samples.clear();
        append_samples(
            &mut samples,
            200,
            &target.id,
            Stage::Investigate,
            &[true, true, true],
        );
        let regular = recommend(
            std::slice::from_ref(&target),
            &samples,
            &request(Stage::Investigate),
        );
        assert_eq!(regular.chosen.as_deref(), Some(target.id.as_str()));
        assert!(
            !regular
                .explanation
                .contains("标记为「试用候选，需人工验收」")
        );
    }

    #[test]
    fn every_fifth_stage_opportunity_selects_a_trial_candidate() {
        let stage = Stage::Implement;
        let regular = model("vendor/regular@v1", 1_000_000, 0);
        let trial = model("vendor/trial@v1", 2_000_000, 0);
        let mut samples = Vec::new();
        append_samples(&mut samples, 1, &regular.id, stage, &[true, true, true]);
        append_samples(&mut samples, 4, &trial.id, stage, &[true]);
        let req = request(stage);

        let exploring = recommend(&[regular.clone(), trial.clone()], &samples, &req);
        assert_eq!(exploring.chosen.as_deref(), Some(trial.id.as_str()));
        assert!(exploring.explanation.contains("每第5次同阶段机会"));
        assert!(
            exploring
                .explanation
                .contains("标记为「试用候选，需人工验收」")
        );
        assert!(exploring.explanation.contains("假设分 70（非实绩）"));
        assert!(
            exploring
                .explanation
                .contains("常规首选「vendor/regular@v1」未最终入选")
        );

        samples.push(sample(5, &regular.id, stage, true));
        let normal = recommend(&[regular.clone(), trial.clone()], &samples, &req);
        assert_eq!(normal.chosen.as_deref(), Some(regular.id.as_str()));
        assert!(
            normal
                .explanation
                .contains("「vendor/trial@v1」未入选：同阶段有效样本仅 1 条且无失败")
        );
        assert!(!normal.explanation.contains("本次达到每第5次同阶段机会"));
    }

    #[test]
    fn trial_order_is_samples_then_cost_then_id_with_budget_filtering() {
        let stage = Stage::Investigate;
        let sampled = model("vendor/sampled@v1", 0, 0);
        let costly = model("vendor/costly@v1", 2_000_000, 0);
        let zeta = model("vendor/zeta@v1", 1_000_000, 0);
        let alpha = model("vendor/alpha@v1", 1_000_000, 0);
        let samples = vec![sample(1, &sampled.id, stage, true)];
        let pool = vec![sampled.clone(), costly, zeta, alpha.clone()];
        let req = request(stage);

        let decision = recommend(&pool, &samples, &req);
        assert_eq!(decision.chosen.as_deref(), Some(alpha.id.as_str()));
        assert!(
            decision
                .explanation
                .contains("标记为「试用候选，需人工验收」")
        );
        assert!(decision.explanation.contains("假设分 65（非实绩）"));
        assert!(
            decision
                .explanation
                .contains("同阶段样本 1 条，多于优先试用候选的 0 条")
        );

        let mut budgeted_req = request(stage);
        budgeted_req.budget = Some(500);
        let budgeted = recommend(&pool, &samples, &budgeted_req);
        assert_eq!(budgeted.chosen.as_deref(), Some(sampled.id.as_str()));
        assert!(budgeted.explanation.contains("超过预算 500 微美元"));
        assert!(budgeted.explanation.contains("更少样本试用组（样本数 0"));
    }
}
