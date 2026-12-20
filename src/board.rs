use crate::pool::{self, Model, Sample};
use crate::routing::{Decision, Request, Stage};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const STATE_VERSION: u32 = 2;
const INDEPENDENT_RUN_BASE: u64 = 1_u64 << 63;
const ESTIMATED_INPUT_TOKENS: u64 = 4_000;
const ESTIMATED_OUTPUT_TOKENS: u64 = 1_000;
const STATE_FILE_NAME: &str = "state.json";
const LOCK_FILE_NAME: &str = "relay.lock";
const ASSESSMENTS_FILE_NAME: &str = "assessments.json";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub enum Action {
    Correct(String),
    PauseEdits,
    ResumeEdits,
    Queue,
    Record(String),
    Accept,
    Reject,
}

pub struct Board {
    tasks: Vec<Task>,
    samples: Vec<Sample>,
    next_task_id: u64,
    next_round_id: u64,
    data_dir: PathBuf,
    state_path: PathBuf,
    lock_file: Arc<File>,
    models: Vec<Model>,
    assessments: Vec<Sample>,
    budget: Option<u64>,
    selection_errors: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub goal: String,
    pub edits_paused: bool,
    pub stage: Stage,
    original_goal: String,
    high_risk: bool,
    created_at: u64,
    updated_at: u64,
    latest_suggestion: Decision,
    rounds: Vec<Handoff>,
    history: Vec<HistoryEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryEntry {
    at: u64,
    action: String,
    detail: String,
    basis: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Handoff {
    run: u64,
    model: String,
    stage: Stage,
    goal: String,
    high_risk: bool,
    budget: Option<u64>,
    basis: String,
    pause_boundary: String,
    created_at: u64,
    state: RoundState,
    result: Option<RecordedResult>,
    adjudication: Option<Adjudication>,
    invalidation: Option<Invalidation>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum RoundState {
    AwaitingReport,
    AwaitingAcceptance,
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RecordedResult {
    text: String,
    at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Adjudication {
    passed: bool,
    at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Invalidation {
    at: u64,
    reason: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredState {
    version: u32,
    next_task_id: u64,
    next_round_id: u64,
    tasks: Vec<Task>,
    samples: Vec<Sample>,
}

impl Handoff {
    fn is_pending(&self) -> bool {
        self.invalidation.is_none()
            && matches!(
                self.state,
                RoundState::AwaitingReport | RoundState::AwaitingAcceptance
            )
    }

    fn effective_state_label(&self) -> &'static str {
        if self.invalidation.is_some() {
            return "已失效";
        }
        match self.state {
            RoundState::AwaitingReport => "待回报",
            RoundState::AwaitingAcceptance => "待验收",
            RoundState::Accepted => "已验收通过",
            RoundState::Rejected => "已验收驳回",
        }
    }
}

impl Board {
    pub fn open_default() -> Result<Self, String> {
        let data_dir = default_data_dir()?;
        Self::open_at(&data_dir)
    }

    fn open_at(data_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(data_dir)
            .map_err(|error| format!("无法创建 Relay 数据目录 {}：{error}", data_dir.display()))?;

        let lock_path = data_dir.join(LOCK_FILE_NAME);
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|error| format!("无法打开单写者锁文件 {}：{error}", lock_path.display()))?;
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(format!(
                    "数据目录 {} 已被另一个 Relay 实例占用，不能并发写入",
                    data_dir.display()
                ));
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(format!("无法锁定数据目录 {}：{error}", data_dir.display()));
            }
        }

        let state_path = data_dir.join(STATE_FILE_NAME);
        let stored = match load_state(&state_path)? {
            Some(stored) => stored,
            None => StoredState {
                version: STATE_VERSION,
                next_task_id: 1,
                next_round_id: 1,
                tasks: Vec::new(),
                samples: Vec::new(),
            },
        };

        let mut board = Self {
            tasks: stored.tasks,
            samples: stored.samples,
            next_task_id: stored.next_task_id,
            next_round_id: stored.next_round_id,
            data_dir: data_dir.to_path_buf(),
            state_path,
            lock_file: Arc::new(lock_file),
            models: Vec::new(),
            assessments: Vec::new(),
            budget: None,
            selection_errors: Vec::new(),
        };
        board.reload_context();
        board.recompute_all_suggestions();
        Ok(board)
    }

    fn draft(&self) -> Self {
        Self {
            tasks: self.tasks.clone(),
            samples: self.samples.clone(),
            next_task_id: self.next_task_id,
            next_round_id: self.next_round_id,
            data_dir: self.data_dir.clone(),
            state_path: self.state_path.clone(),
            lock_file: Arc::clone(&self.lock_file),
            models: self.models.clone(),
            assessments: self.assessments.clone(),
            budget: self.budget,
            selection_errors: self.selection_errors.clone(),
        }
    }

    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    pub fn create(&mut self, goal: &str) -> Result<u64, String> {
        if goal.trim().is_empty() {
            return Err("任务目标不能为空".to_owned());
        }

        let mut draft = self.draft();
        let id = draft.next_task_id;
        draft.next_task_id = id
            .checked_add(1)
            .ok_or_else(|| "任务编号已达到上限".to_owned())?;
        let at = now_secs();
        let mut task = Task {
            id,
            goal: goal.to_owned(),
            edits_paused: false,
            stage: Stage::Plan,
            original_goal: goal.to_owned(),
            high_risk: false,
            created_at: at,
            updated_at: at,
            latest_suggestion: Decision {
                chosen: None,
                explanation: String::new(),
            },
            rounds: Vec::new(),
            history: Vec::new(),
        };
        let suggestion = compute_suggestion(
            &task,
            &draft.models,
            &draft.assessments,
            &draft.samples,
            draft.budget,
            &draft.selection_errors,
        );
        task.latest_suggestion = suggestion.clone();
        push_history(
            &mut task,
            at,
            "创建任务",
            format!("记录原始用户目标：{}；默认阶段「规划」、普通风险。", goal),
            suggestion.explanation,
        );
        draft.tasks.push(task);
        self.commit_draft(draft)?;
        Ok(id)
    }

    pub fn refresh(&mut self) -> Result<(), String> {
        let mut draft = self.draft();
        let errors = draft.reload_context();
        let at = now_secs();
        let detail = if errors.is_empty() {
            "重新加载模型池、独立评测与预算配置，并重新计算建议。"
        } else {
            "刷新发现配置异常，模型选择已禁用；任务和历史仍保留。"
        };
        for index in 0..draft.tasks.len() {
            let suggestion = compute_suggestion(
                &draft.tasks[index],
                &draft.models,
                &draft.assessments,
                &draft.samples,
                draft.budget,
                &draft.selection_errors,
            );
            draft.tasks[index].latest_suggestion = suggestion.clone();
            push_history(
                &mut draft.tasks[index],
                at,
                "刷新",
                detail,
                suggestion.explanation,
            );
        }
        self.commit_draft(draft)?;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("；"))
        }
    }

    fn commit_draft(&mut self, draft: Self) -> Result<(), String> {
        let stored = draft.to_stored();
        atomic_save(&draft.state_path, &stored)?;
        *self = draft;
        Ok(())
    }

    fn to_stored(&self) -> StoredState {
        StoredState {
            version: STATE_VERSION,
            next_task_id: self.next_task_id,
            next_round_id: self.next_round_id,
            tasks: self.tasks.clone(),
            samples: self.samples.clone(),
        }
    }

    fn reload_context(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        match pool::load(&self.data_dir) {
            Ok(models) => self.models = models,
            Err(error) => {
                self.models.clear();
                errors.push(format!("模型池加载失败：{error}"));
            }
        }
        match load_assessments(&self.data_dir.join(ASSESSMENTS_FILE_NAME)) {
            Ok(samples) => self.assessments = samples,
            Err(error) => {
                self.assessments.clear();
                errors.push(format!("独立评测加载失败：{error}"));
            }
        }
        match read_budget_from_env() {
            Ok(budget) => self.budget = budget,
            Err(error) => {
                self.budget = None;
                errors.push(format!("预算配置无效：{error}"));
            }
        }
        self.selection_errors = errors.clone();
        errors
    }

    fn recompute_all_suggestions(&mut self) {
        for index in 0..self.tasks.len() {
            let suggestion = compute_suggestion(
                &self.tasks[index],
                &self.models,
                &self.assessments,
                &self.samples,
                self.budget,
                &self.selection_errors,
            );
            self.tasks[index].latest_suggestion = suggestion;
        }
    }

    pub fn prepare(&mut self, id: u64, stage: Stage, high_risk: bool) -> Result<(), String> {
        let mut draft = self.draft();
        let index = draft
            .tasks
            .iter()
            .position(|task| task.id == id)
            .ok_or_else(|| format!("找不到任务 {id}"))?;

        {
            let task = &draft.tasks[index];
            if let Some(round) = task.rounds.last().filter(|round| round.is_pending()) {
                return Err(format!(
                    "第 {} 轮仍处于「{}」，结案或失效前不能准备下一步",
                    round.run,
                    round.effective_state_label()
                ));
            }
            if stage == Stage::Implement && task.edits_paused {
                return Err(
                    "修改已暂停，禁止准备新的「明确实施」步骤；可准备只读调查或先恢复修改"
                        .to_owned(),
                );
            }
        }

        let at = now_secs();
        {
            let task = &mut draft.tasks[index];
            task.stage = stage;
            task.high_risk = high_risk;
            task.updated_at = at;
        }
        let suggestion = compute_suggestion(
            &draft.tasks[index],
            &draft.models,
            &draft.assessments,
            &draft.samples,
            draft.budget,
            &draft.selection_errors,
        );
        draft.tasks[index].latest_suggestion = suggestion.clone();
        push_history(
            &mut draft.tasks[index],
            at,
            "准备下一步",
            format!(
                "安排阶段「{}」，风险「{}」；只计算建议，尚未生成交接单或对外发送。",
                stage.label(),
                if high_risk { "高风险" } else { "普通" }
            ),
            suggestion.explanation,
        );
        self.commit_draft(draft)
    }

    pub fn apply(&mut self, id: u64, action: Action) -> Result<(), String> {
        let mut draft = self.draft();
        let index = draft
            .tasks
            .iter()
            .position(|task| task.id == id)
            .ok_or_else(|| format!("找不到任务 {id}"))?;
        let at = now_secs();

        match action {
            Action::Correct(new_goal) => {
                if new_goal.trim().is_empty() {
                    return Err("改口后的目标不能为空".to_owned());
                }

                {
                    let task = &mut draft.tasks[index];
                    if task.goal == new_goal {
                        push_history(
                            task,
                            at,
                            "用户改口",
                            "新文本与当前目标相同；现有交接与待验收结果未失效。",
                            "用户确认当前目标未变。",
                        );
                        return self.commit_draft(draft);
                    }

                    let old_goal = task.goal.clone();
                    task.goal = new_goal.clone();
                    task.updated_at = at;
                    let mut invalidated_run = None;
                    if let Some(round) = task.rounds.last_mut().filter(|round| round.is_pending()) {
                        round.invalidation = Some(Invalidation {
                            at,
                            reason:
                                "用户改口：旧交接单或待验收结果不再对应当前目标，不纳入新目标。"
                                    .to_owned(),
                        });
                        invalidated_run = Some(round.run);
                    }
                    let invalidation_text = invalidated_run
                        .map(|run| format!("第 {run} 轮未结交接或待验收结果已标为失效。"))
                        .unwrap_or_else(|| "没有需要失效的未结交接。".to_owned());
                    push_history(
                        task,
                        at,
                        "用户改口",
                        format!(
                            "目标由「{old_goal}」更新为「{new_goal}」；原始目标与旧原文保留；{invalidation_text}"
                        ),
                        "用户明确改口；旧内容不纳入新目标，外部执行状态未确认。",
                    );
                }

                let suggestion = compute_suggestion(
                    &draft.tasks[index],
                    &draft.models,
                    &draft.assessments,
                    &draft.samples,
                    draft.budget,
                    &draft.selection_errors,
                );
                draft.tasks[index].latest_suggestion = suggestion;
                self.commit_draft(draft)
            }
            Action::PauseEdits => {
                let task = &mut draft.tasks[index];
                let already_paused = task.edits_paused;
                task.edits_paused = true;
                task.updated_at = at;
                let mut invalidated_run = None;
                if let Some(round) = task.rounds.last_mut().filter(|round| round.is_pending())
                    && round.stage == Stage::Implement
                {
                    round.invalidation = Some(Invalidation {
                        at,
                        reason:
                            "用户暂停修改：未结实施交接受影响；外部执行状态未确认，Relay 不会自动停止外部执行。"
                                .to_owned(),
                    });
                    invalidated_run = Some(round.run);
                }
                let detail = if let Some(run) = invalidated_run {
                    format!(
                        "已暂停修改；第 {run} 轮未结实施交接标为失效；外部执行状态未确认，独立只读调查不被中断。"
                    )
                } else if already_paused {
                    "修改已处于暂停状态；没有新增失效轮次，外部执行状态未确认。".to_owned()
                } else {
                    "已暂停修改并禁止新的实施交接；独立只读调查不被中断，外部执行状态未确认。"
                        .to_owned()
                };
                push_history(
                    task,
                    at,
                    "暂停修改",
                    detail,
                    "用户暂停修改；Relay 仅管理本地交接边界，无外部自动停止能力。",
                );
                self.commit_draft(draft)
            }
            Action::ResumeEdits => {
                let task = &mut draft.tasks[index];
                let was_paused = task.edits_paused;
                task.edits_paused = false;
                task.updated_at = at;
                let detail = if was_paused {
                    "修改许可已恢复；不会自动重发此前失效或已结束的交接，需要重新准备并入队。"
                } else {
                    "修改原本未暂停；未重发任何交接。"
                };
                push_history(
                    task,
                    at,
                    "恢复修改",
                    detail,
                    "用户恢复修改许可；ResumeEdits 不自动重复 Queue。",
                );
                self.commit_draft(draft)
            }
            Action::Queue => {
                let run = draft.next_round_id;
                {
                    let task = &draft.tasks[index];
                    if let Some(round) = task.rounds.last().filter(|round| round.is_pending()) {
                        return Err(format!(
                            "第 {} 轮仍处于「{}」，禁止重复入队；请先完成记录与验收，或明确改口/暂停",
                            round.run,
                            round.effective_state_label()
                        ));
                    }
                    if task.edits_paused && task.stage == Stage::Implement {
                        return Err(
                            "修改已暂停，禁止安排新的实施交接；可准备只读调查或先恢复修改"
                                .to_owned(),
                        );
                    }
                }
                if run >= INDEPENDENT_RUN_BASE {
                    return Err("本地轮次号已达到上限，无法继续生成交接单".to_owned());
                }

                let previous_suggestion = draft.tasks[index].latest_suggestion.clone();
                let load_errors = draft.reload_context();
                let suggestion = compute_suggestion(
                    &draft.tasks[index],
                    &draft.models,
                    &draft.assessments,
                    &draft.samples,
                    draft.budget,
                    &draft.selection_errors,
                );
                draft.tasks[index].latest_suggestion = suggestion.clone();

                if !load_errors.is_empty() {
                    let error = load_errors.join("；");
                    push_history(
                        &mut draft.tasks[index],
                        at,
                        "入队失败",
                        format!("入队前重读发现配置异常，模型选择已禁用，未生成交接单：{error}"),
                        suggestion.explanation,
                    );
                    self.commit_draft(draft)?;
                    return Err(format!("无法入队：{error}"));
                }

                let Some(chosen) = suggestion.chosen.clone() else {
                    push_history(
                        &mut draft.tasks[index],
                        at,
                        "入队失败",
                        "入队前重读模型池与独立评测后没有可用候选，未生成交接单。",
                        suggestion.explanation,
                    );
                    self.commit_draft(draft)?;
                    return Err("无法入队：没有可用的模型候选".to_owned());
                };

                if !same_decision(&previous_suggestion, &suggestion) {
                    push_history(
                        &mut draft.tasks[index],
                        at,
                        "入队前复核",
                        "重读模型池后原建议发生变动，仅刷新建议，尚未入队；请确认最新建议后再次 Queue。",
                        suggestion.explanation,
                    );
                    self.commit_draft(draft)?;
                    return Err(
                        "模型建议已变化，已刷新建议但未入队；请确认最新建议后再次入队".to_owned(),
                    );
                }

                let next_round_id = run
                    .checked_add(1)
                    .ok_or_else(|| "轮次号已达到上限".to_owned())?;
                draft.next_round_id = next_round_id;
                let (round_stage, round_goal, round_high_risk, edits_paused) = {
                    let task = &draft.tasks[index];
                    (
                        task.stage,
                        task.goal.clone(),
                        task.high_risk,
                        task.edits_paused,
                    )
                };
                let pause_boundary = if edits_paused {
                    "修改已暂停：禁止新实施，仅允许本单明确指定的只读工作；外部执行状态未确认，Relay 不会自动停止外部执行。"
                        .to_owned()
                } else {
                    "本单只覆盖所列阶段与目标；用户要求暂停修改时须停止实施，独立只读调查不因此失效；外部执行状态未确认。"
                        .to_owned()
                };
                let round = Handoff {
                    run,
                    model: chosen.clone(),
                    stage: round_stage,
                    goal: round_goal.clone(),
                    high_risk: round_high_risk,
                    budget: draft.budget,
                    basis: suggestion.explanation.clone(),
                    pause_boundary,
                    created_at: at,
                    state: RoundState::AwaitingReport,
                    result: None,
                    adjudication: None,
                    invalidation: None,
                };
                draft.tasks[index].rounds.push(round);
                push_history(
                    &mut draft.tasks[index],
                    at,
                    "入队",
                    format!(
                        "第 {run} 轮：模型「{chosen}」，阶段「{}」，目标「{round_goal}」；生成不可变本地交接单，状态「待回报」；不对外发送，外部执行状态未确认。",
                        round_stage.label()
                    ),
                    suggestion.explanation,
                );
                self.commit_draft(draft)
            }
            Action::Record(text) => {
                if text.trim().is_empty() {
                    return Err("人工记录的实际结果不能为空".to_owned());
                }
                let run;
                {
                    let task = &mut draft.tasks[index];
                    let Some(round) = task.rounds.last_mut() else {
                        return Err("尚无本地交接单，不能记录结果".to_owned());
                    };
                    if let Some(invalidation) = &round.invalidation {
                        return Err(format!(
                            "第 {} 轮交接单已失效（{}），不能记录结果",
                            round.run, invalidation.reason
                        ));
                    }
                    match round.state {
                        RoundState::AwaitingReport => {}
                        RoundState::AwaitingAcceptance => {
                            return Err(format!(
                                "第 {} 轮已记录结果并处于「待验收」，不能重复记录或覆盖原文",
                                round.run
                            ));
                        }
                        RoundState::Accepted | RoundState::Rejected => {
                            return Err(format!(
                                "第 {} 轮已结案（{}），请准备下一步后再记录",
                                round.run,
                                round.effective_state_label()
                            ));
                        }
                    }
                    round.state = RoundState::AwaitingAcceptance;
                    round.result = Some(RecordedResult {
                        text: text.clone(),
                        at,
                    });
                    task.updated_at = at;
                    run = round.run;
                }
                push_history(
                    &mut draft.tasks[index],
                    at,
                    "人工记录结果",
                    format!(
                        "第 {run} 轮人工记录实际结果，状态改为「待验收」；原文保留，尚未写入样本或计分。"
                    ),
                    "人工录入实际结果；只有 Accept 或 Reject 验收后才写入一个对应 Sample。",
                );
                self.commit_draft(draft)
            }
            Action::Accept => {
                Self::decide_in_draft(&mut draft, index, true)?;
                self.commit_draft(draft)
            }
            Action::Reject => {
                Self::decide_in_draft(&mut draft, index, false)?;
                self.commit_draft(draft)
            }
        }
    }

    fn decide_in_draft(draft: &mut Self, index: usize, passed: bool) -> Result<(), String> {
        let at = now_secs();
        let (run, model, stage) = {
            let task = &draft.tasks[index];
            let Some(round) = task.rounds.last() else {
                return Err("尚无本地交接单，不能验收".to_owned());
            };
            if let Some(invalidation) = &round.invalidation {
                return Err(format!(
                    "第 {} 轮已失效（{}），不能验收、计分或加入建议依据",
                    round.run, invalidation.reason
                ));
            }
            match round.state {
                RoundState::AwaitingReport => {
                    return Err(format!(
                        "第 {} 轮仍为「待回报」，必须先人工记录实际结果后才能验收",
                        round.run
                    ));
                }
                RoundState::AwaitingAcceptance => {}
                RoundState::Accepted => {
                    return Err(format!(
                        "第 {} 轮已验收通过且已计分，禁止重复写入样本",
                        round.run
                    ));
                }
                RoundState::Rejected => {
                    return Err(format!(
                        "第 {} 轮已验收驳回且已计分，禁止重复写入样本",
                        round.run
                    ));
                }
            }
            (round.run, round.model.clone(), round.stage)
        };

        if draft.samples.iter().any(|sample| sample.run == run) {
            return Err(format!("第 {run} 轮已存在本地验收样本，禁止重复计分"));
        }

        {
            let round = draft.tasks[index]
                .rounds
                .last_mut()
                .ok_or_else(|| "尚无本地交接单，不能验收".to_owned())?;
            round.state = if passed {
                RoundState::Accepted
            } else {
                RoundState::Rejected
            };
            round.adjudication = Some(Adjudication { passed, at });
        }
        draft.tasks[index].updated_at = at;
        draft.samples.push(Sample {
            run,
            model,
            stage,
            passed,
        });

        let suggestion = compute_suggestion(
            &draft.tasks[index],
            &draft.models,
            &draft.assessments,
            &draft.samples,
            draft.budget,
            &draft.selection_errors,
        );
        draft.tasks[index].latest_suggestion = suggestion.clone();
        push_history(
            &mut draft.tasks[index],
            at,
            if passed {
                "验收通过"
            } else {
                "验收驳回"
            },
            format!(
                "第 {run} 轮验收{}；保留人工记录原文与决定；写入 1 条对应本地样本（passed={passed}）并重算建议；未验收不得计分。",
                if passed { "通过" } else { "驳回" }
            ),
            suggestion.explanation,
        );
        Ok(())
    }

    pub fn overview(&self) -> String {
        let mut lines = vec![
            "Relay 工作台（本地人工交接模式）".to_owned(),
            format!(
                "数据目录：{}（可由 RELAY_DATA_DIR 指定）",
                self.data_dir.display()
            ),
            format!("状态文件：{}", self.state_path.display()),
            format!(
                "模型池配置：{}；独立评测配置：{}",
                self.data_dir.join("models.json").display(),
                self.data_dir.join(ASSESSMENTS_FILE_NAME).display()
            ),
            format!(
                "模型池：{} 个模型；独立评测 {} 条；本地验收样本 {} 条。",
                self.models.len(),
                self.assessments.len(),
                self.samples.len()
            ),
            "单价单位：输入/输出费率均为「每百万 token 的微美元」；每次建议按输入 4000、输出 1000 token 估算，仅用于选模估算。"
                .to_owned(),
        ];

        let budget_error = self
            .selection_errors
            .iter()
            .any(|error| error.contains("RELAY_BUDGET_MICRO_USD"));
        let budget_text = if budget_error {
            "预算：RELAY_BUDGET_MICRO_USD 配置错误，模型选择已禁用。".to_owned()
        } else {
            match self.budget {
                None => "预算：未设置（None，不限制预算）。".to_owned(),
                Some(0) => "预算：0 微美元（显式 0，只允许免费候选）。".to_owned(),
                Some(value) => format!("预算：{value} 微美元。"),
            }
        };
        lines.push(budget_text);

        if self.selection_errors.is_empty() {
            lines.push("模型选择：可用；证据先采用独立评测，再采用本地验收。".to_owned());
        } else {
            lines.push("模型选择：已禁用；仍可查看任务与历史，修复后执行 refresh。".to_owned());
        }

        if self.models.is_empty() {
            lines.push("模型池明细：空（models.json 缺失或没有模型）。".to_owned());
        } else {
            lines.push("模型池明细：".to_owned());
            for model in &self.models {
                let enabled = if model.enabled { "启用" } else { "停用" };
                let input = model
                    .input_per_million
                    .map(|value| format!("{value} 微美元/百万 token"))
                    .unwrap_or_else(|| "未配置".to_owned());
                let output = model
                    .output_per_million
                    .map(|value| format!("{value} 微美元/百万 token"))
                    .unwrap_or_else(|| "未配置".to_owned());
                lines.push(format!(
                    "  - {enabled} {}：输入 {input}，输出 {output}",
                    model.id
                ));
            }
        }

        if self.selection_errors.is_empty() {
            lines.push("错误：无。".to_owned());
        } else {
            for error in &self.selection_errors {
                lines.push(format!("错误：{error}"));
            }
        }

        lines.extend([
            "帮助：".to_owned(),
            "  - create：记录任务目标；默认「规划」、普通风险，只计算建议。".to_owned(),
            "  - prepare：为选中任务选择阶段与风险并重算建议；不生成交接单。".to_owned(),
            "  - Queue：重读模型池与独立评测；有候选且建议未变时才生成不可变本地交接单，状态「待回报」，不对外发送。".to_owned(),
            "  - Record：人工粘贴实际结果（不能为空），状态转「待验收」，不写入样本或计分。".to_owned(),
            "  - Accept / Reject：验收后各写入 1 条对应 Sample 并重算建议；未验收不得重复计分。".to_owned(),
            "  - Correct：更新目标并保留原始目标与旧原文；旧未结交接或待验收结果标为失效。".to_owned(),
            "  - PauseEdits：禁止新实施并使未结实施交接失效；独立只读调查不被中断；ResumeEdits 不自动重发。".to_owned(),
            "  - refresh：重读 models.json、assessments.json 与预算；异常时禁用选模但仍保留历史。".to_owned(),
            "  - 提醒：外部执行状态未确认；Relay 不自动运行、发送或停止外部工作，仅生成本地人工交接单。".to_owned(),
        ]);
        lines.join("\n")
    }
}

impl Task {
    pub fn status(&self) -> String {
        if let Some(round) = self.rounds.last() {
            let mut status = if let Some(invalidation) = &round.invalidation {
                format!(
                    "已失效：第 {} 轮「{}」交接失效（{}）；外部执行状态未确认",
                    round.run,
                    round.stage.label(),
                    invalidation.reason
                )
            } else {
                match round.state {
                    RoundState::AwaitingReport => format!(
                        "待回报：第 {} 轮「{}」（模型「{}」）；仅本地人工交接，不是自动运行",
                        round.run,
                        round.stage.label(),
                        round.model
                    ),
                    RoundState::AwaitingAcceptance => format!(
                        "待验收：第 {} 轮已人工记录结果，等待 Accept 或 Reject",
                        round.run
                    ),
                    RoundState::Accepted => {
                        format!("已验收通过：第 {} 轮；可准备下一步", round.run)
                    }
                    RoundState::Rejected => {
                        format!("已验收驳回：第 {} 轮；可调整后准备下一步", round.run)
                    }
                }
            };
            if self.edits_paused {
                status.push_str("；修改已暂停，禁止新实施，外部执行状态未确认");
            }
            return one_line(&status);
        }

        if self.edits_paused {
            return "已暂停修改；禁止新实施，外部执行状态未确认；尚无本地交接".to_owned();
        }

        let status = match &self.latest_suggestion.chosen {
            Some(chosen) => format!(
                "待准备：当前建议模型「{chosen}」（阶段「{}」）；尚未入队",
                self.stage.label()
            ),
            None => format!(
                "待准备：阶段「{}」暂无可用候选，尚未入队",
                self.stage.label()
            ),
        };
        one_line(&status)
    }

    pub fn details(&self) -> String {
        let mut lines = vec![
            format!("任务 #{}", self.id),
            format!("目标：{}", self.goal),
            format!("原始目标：{}", self.original_goal),
            format!(
                "当前阶段：{}；风险：{}",
                self.stage.label(),
                if self.high_risk {
                    "高风险"
                } else {
                    "普通"
                }
            ),
            format!(
                "修改边界：{}",
                if self.edits_paused {
                    "已暂停修改；禁止新实施，仅允许独立只读调查；外部执行状态未确认"
                } else {
                    "未暂停修改；仅按本地人工交接执行，Relay 不自动运行外部工作"
                }
            ),
            format!("当前状态：{}", self.status()),
        ];

        match &self.latest_suggestion.chosen {
            Some(chosen) => lines.push(format!(
                "最新模型建议：模型「{chosen}」，阶段「{}」",
                self.stage.label()
            )),
            None => lines.push(format!(
                "最新模型建议：无可用候选，阶段「{}」",
                self.stage.label()
            )),
        }
        lines.push("最新建议依据：".to_owned());
        lines.push(self.latest_suggestion.explanation.clone());

        if let Some(round) = self.rounds.last() {
            lines.push("结果：".to_owned());
            lines.push(format!(
                "  交接/验收状态：{}",
                round.effective_state_label()
            ));
            if let Some(invalidation) = &round.invalidation {
                lines.push(format!(
                    "  失效标记：{}（{}）",
                    invalidation.reason,
                    format_time(invalidation.at)
                ));
            }
            if let Some(result) = &round.result {
                lines.push(if round.invalidation.is_some() {
                    "  人工记录结果（原文，已失效且不纳入新目标）：".to_owned()
                } else {
                    "  人工记录结果（原文）：".to_owned()
                });
                lines.push(result.text.clone());
                lines.push(format!("  记录时间：{}", format_time(result.at)));
            } else {
                lines.push("  人工记录结果：尚无。".to_owned());
            }
            if let Some(adjudication) = &round.adjudication {
                lines.push(format!(
                    "  验收决定：{}（{}）",
                    if adjudication.passed {
                        "Accept 通过"
                    } else {
                        "Reject 驳回"
                    },
                    format_time(adjudication.at)
                ));
            } else if round.invalidation.is_some() {
                lines.push("  验收决定：已失效，未写入 Sample。".to_owned());
            } else if round.state == RoundState::AwaitingReport {
                lines.push("  验收决定：尚未记录结果，不能验收或计分。".to_owned());
            } else {
                lines.push("  验收决定：待验收，尚未写入 Sample。".to_owned());
            }

            lines.push(format!(
                "最近交接单（第 {} 轮，不可变本地快照，可整段复制）",
                round.run
            ));
            lines.push(format!("  轮次号：{}", round.run));
            lines.push(format!("  模型：{}", round.model));
            lines.push(format!("  阶段：{}", round.stage.label()));
            lines.push(format!(
                "  风险：{}",
                if round.high_risk {
                    "高风险"
                } else {
                    "普通"
                }
            ));
            lines.push(format!("  具体目标：{}", round.goal));
            lines.push(format!("  暂停边界：{}", round.pause_boundary));
            lines.push(format!(
                "  预算：{}",
                match round.budget {
                    Some(0) => "0 微美元（只允许免费候选）".to_owned(),
                    Some(value) => format!("{value} 微美元"),
                    None => "未设置（None）".to_owned(),
                }
            ));
            lines.push(format!("  生成时间：{}", format_time(round.created_at)));
            lines.push(format!("  交接单状态：{}", round.effective_state_label()));
            lines.push("  当时依据：".to_owned());
            for basis_line in round.basis.lines() {
                lines.push(format!("    {basis_line}"));
            }
            lines.push(
                "  执行方式：仅本地人工交接；不对外发送，不自动运行或停止外部工作。".to_owned(),
            );
        } else {
            lines.push("结果：尚无本地交接单或人工记录。".to_owned());
        }

        if self.rounds.len() > 1 {
            lines.push("此前轮次：".to_owned());
            for round in &self.rounds[..self.rounds.len() - 1] {
                lines.push(format!(
                    "  第 {} 轮：{}；模型「{}」；状态：{}；目标：{}",
                    round.run,
                    round.stage.label(),
                    round.model,
                    round.effective_state_label(),
                    round.goal
                ));
                if let Some(invalidation) = &round.invalidation {
                    lines.push(format!("    失效原因：{}", invalidation.reason));
                }
                if let Some(result) = &round.result {
                    lines.push(format!(
                        "    人工记录结果原文{}：{}",
                        if round.invalidation.is_some() {
                            "（已失效，不纳入新目标）"
                        } else {
                            ""
                        },
                        result.text
                    ));
                }
            }
        }

        lines.push("提醒：外部执行状态未确认；Relay 只维护本地人工交接与验收记录。".to_owned());
        lines.join("\n")
    }

    pub fn history(&self) -> String {
        self.history
            .iter()
            .map(|entry| {
                format!(
                    "[{}] {}｜{}｜依据：{}",
                    format_time(entry.at),
                    inline_text(&entry.action),
                    inline_text(&entry.detail),
                    inline_text(&entry.basis)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn push_history(
    task: &mut Task,
    at: u64,
    action: &str,
    detail: impl Into<String>,
    basis: impl Into<String>,
) {
    task.updated_at = at;
    task.history.push(HistoryEntry {
        at,
        action: action.to_owned(),
        detail: detail.into(),
        basis: basis.into(),
    });
}

fn same_decision(left: &Decision, right: &Decision) -> bool {
    left.chosen == right.chosen && left.explanation == right.explanation
}

fn inline_text(text: &str) -> String {
    text.replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn one_line(text: &str) -> String {
    inline_text(text)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn format_time(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let within_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = within_day / 3_600;
    let minute = (within_day % 3_600) / 60;
    let second = within_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

fn compute_suggestion(
    task: &Task,
    models: &[Model],
    assessments: &[Sample],
    local_samples: &[Sample],
    budget: Option<u64>,
    selection_errors: &[String],
) -> Decision {
    if !selection_errors.is_empty() {
        return Decision {
            chosen: None,
            explanation: format!("模型选择已禁用：{}", selection_errors.join("；")),
        };
    }
    let request = build_request(task, budget);
    let samples = combined_samples(assessments, local_samples);
    pool::recommend(models, &samples, &request)
}

fn build_request(task: &Task, budget: Option<u64>) -> Request {
    let exclude = if task.stage == Stage::Review {
        task.rounds
            .iter()
            .rev()
            .find(|round| round.stage == Stage::Implement)
            .map(|round| round.model.clone())
    } else {
        None
    };
    Request {
        stage: task.stage,
        high_risk: task.high_risk,
        input_tokens: ESTIMATED_INPUT_TOKENS,
        output_tokens: ESTIMATED_OUTPUT_TOKENS,
        budget,
        exclude,
    }
}

fn combined_samples(assessments: &[Sample], local_samples: &[Sample]) -> Vec<Sample> {
    let mut samples = Vec::with_capacity(assessments.len() + local_samples.len());
    samples.extend_from_slice(assessments);
    samples.extend_from_slice(local_samples);
    samples
}

fn read_budget_from_env() -> Result<Option<u64>, String> {
    parse_budget(std::env::var_os("RELAY_BUDGET_MICRO_USD"))
}

fn parse_budget(value: Option<OsString>) -> Result<Option<u64>, String> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let Some(text) = raw.to_str() else {
        return Err("RELAY_BUDGET_MICRO_USD 不是有效 UTF-8".to_owned());
    };
    if text.is_empty() {
        return Err("RELAY_BUDGET_MICRO_USD 为空；未设置请移除该变量".to_owned());
    }
    text.parse::<u64>()
        .map(Some)
        .map_err(|error| format!("RELAY_BUDGET_MICRO_USD={text:?} 不是非负整数微美元：{error}"))
}

fn default_data_dir() -> Result<PathBuf, String> {
    if let Some(value) = std::env::var_os("RELAY_DATA_DIR") {
        if value.is_empty() {
            return Err("RELAY_DATA_DIR 不能为空".to_owned());
        }
        return Ok(PathBuf::from(value));
    }
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| "缺少 LOCALAPPDATA，无法定位默认 Relay 数据目录".to_owned())?;
    if local_app_data.is_empty() {
        return Err("LOCALAPPDATA 为空，无法定位默认 Relay 数据目录".to_owned());
    }
    Ok(PathBuf::from(local_app_data).join("Relay"))
}

fn load_assessments(path: &Path) -> Result<Vec<Sample>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!("无法读取 {}：{error}", path.display()));
        }
    };
    let samples: Vec<Sample> = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} 不是合法的 Sample 数组：{error}", path.display()))?;
    for sample in &samples {
        if sample.run < INDEPENDENT_RUN_BASE {
            return Err(format!(
                "{} 中独立评测 run={} 小于 2^63，必须使用无符号 64 位整数上半段，避免混入本地真实轮次",
                path.display(),
                sample.run
            ));
        }
    }
    Ok(samples)
}

fn load_state(path: &Path) -> Result<Option<StoredState>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!("无法读取状态文件 {}：{error}", path.display()));
        }
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "状态文件 {} 已损坏或不是有效 JSON：{error}。已拒绝覆盖，原文件保持不变。",
            path.display()
        )
    })?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| {
            format!(
                "状态文件 {} 缺少有效版本号。已拒绝覆盖，原文件保持不变。",
                path.display()
            )
        })?;
    if version != u64::from(STATE_VERSION) {
        return Err(format!(
            "状态文件 {} 版本 {version} 不受支持（当前 {STATE_VERSION}）。已拒绝覆盖，原文件保持不变。",
            path.display()
        ));
    }
    let state: StoredState = serde_json::from_value(value).map_err(|error| {
        format!(
            "状态文件 {} 字段损坏：{error}。已拒绝覆盖，原文件保持不变。",
            path.display()
        )
    })?;
    validate_state(&state).map_err(|error| {
        format!(
            "状态文件 {} 内部数据不一致：{error}。已拒绝覆盖，原文件保持不变。",
            path.display()
        )
    })?;
    Ok(Some(state))
}

fn validate_state(state: &StoredState) -> Result<(), String> {
    if state.version != STATE_VERSION {
        return Err(format!("版本 {} 不受支持", state.version));
    }
    if state.next_task_id == 0 {
        return Err("next_task_id 不能为 0".to_owned());
    }
    if state.next_round_id == 0 || state.next_round_id > INDEPENDENT_RUN_BASE {
        return Err("next_round_id 超出本地轮次范围".to_owned());
    }

    let mut task_ids = HashSet::new();
    let mut round_ids = HashSet::new();
    for task in &state.tasks {
        if task.id == 0 || task.id >= state.next_task_id {
            return Err(format!("任务编号 {} 与 next_task_id 不一致", task.id));
        }
        if !task_ids.insert(task.id) {
            return Err(format!("任务编号 {} 重复", task.id));
        }
        if task.goal.trim().is_empty() || task.original_goal.trim().is_empty() {
            return Err(format!("任务 {} 的目标为空", task.id));
        }
        for round in &task.rounds {
            if round.run == 0
                || round.run >= INDEPENDENT_RUN_BASE
                || round.run >= state.next_round_id
            {
                return Err(format!("任务 {} 的轮次号 {} 超出范围", task.id, round.run));
            }
            if !round_ids.insert(round.run) {
                return Err(format!("轮次号 {} 重复", round.run));
            }
            if round.model.trim().is_empty() || round.goal.trim().is_empty() {
                return Err(format!("第 {} 轮缺少模型或目标", round.run));
            }
            match round.state {
                RoundState::AwaitingReport => {
                    if round.result.is_some() || round.adjudication.is_some() {
                        return Err(format!("第 {} 轮待回报状态包含结果或决定", round.run));
                    }
                }
                RoundState::AwaitingAcceptance => {
                    if round.result.is_none() || round.adjudication.is_some() {
                        return Err(format!("第 {} 轮待验收状态不一致", round.run));
                    }
                }
                RoundState::Accepted | RoundState::Rejected => {
                    if round.result.is_none()
                        || round.adjudication.is_none()
                        || round.invalidation.is_some()
                    {
                        return Err(format!("第 {} 轮终态数据不一致", round.run));
                    }
                }
            }
            if round.invalidation.is_some() && round.adjudication.is_some() {
                return Err(format!("第 {} 轮已失效却存在验收决定", round.run));
            }
        }
    }

    let mut sampled_runs = HashSet::new();
    for sample in &state.samples {
        if sample.run == 0
            || sample.run >= INDEPENDENT_RUN_BASE
            || sample.run >= state.next_round_id
        {
            return Err(format!("本地样本 run={} 超出范围", sample.run));
        }
        if !sampled_runs.insert(sample.run) {
            return Err(format!("本地样本 run={} 重复计分", sample.run));
        }
        let round = state
            .tasks
            .iter()
            .flat_map(|task| task.rounds.iter())
            .find(|round| round.run == sample.run)
            .ok_or_else(|| format!("本地样本 run={} 找不到对应交接单", sample.run))?;
        if round.invalidation.is_some()
            || !matches!(round.state, RoundState::Accepted | RoundState::Rejected)
        {
            return Err(format!(
                "本地样本 run={} 对应该轮不是已验收终态",
                sample.run
            ));
        }
        if round.model != sample.model || round.stage != sample.stage {
            return Err(format!(
                "本地样本 run={} 的模型或阶段与交接单不一致",
                sample.run
            ));
        }
        let expected_passed = round
            .adjudication
            .as_ref()
            .map(|adjudication| adjudication.passed)
            .ok_or_else(|| format!("第 {} 轮缺少验收决定", round.run))?;
        if expected_passed != sample.passed {
            return Err(format!(
                "本地样本 run={} 的 passed 与验收决定不一致",
                sample.run
            ));
        }
    }

    for task in &state.tasks {
        for round in &task.rounds {
            let sample_count = state
                .samples
                .iter()
                .filter(|sample| sample.run == round.run)
                .count();
            let terminal = round.invalidation.is_none()
                && matches!(round.state, RoundState::Accepted | RoundState::Rejected);
            if terminal && sample_count != 1 {
                return Err(format!(
                    "第 {} 轮已验收但对应样本数为 {sample_count}",
                    round.run
                ));
            }
            if !terminal && sample_count != 0 {
                return Err(format!(
                    "第 {} 轮未验收终态却有 {sample_count} 条样本",
                    round.run
                ));
            }
        }
    }
    Ok(())
}

fn atomic_save(path: &Path, state: &StoredState) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| format!("无法序列化 Relay 状态：{error}"))?;
    let parent = path
        .parent()
        .ok_or_else(|| format!("状态文件 {} 缺少父目录", path.display()))?;
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(
        ".relay-state-{}-{}-{counter}.tmp",
        std::process::id(),
        now_nanos()
    ));

    let mut created_temp = false;
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|error| format!("无法创建临时状态文件 {}：{error}", temp_path.display()))?;
        created_temp = true;
        file.write_all(&bytes)
            .map_err(|error| format!("无法写入临时状态文件 {}：{error}", temp_path.display()))?;
        file.sync_all()
            .map_err(|error| format!("无法同步临时状态文件 {}：{error}", temp_path.display()))?;
        drop(file);
        replace_file(&temp_path, path)
    })();

    if created_temp && result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(target_os = "windows")]
fn replace_file(source: &Path, destination: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let source: Vec<u16> = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let destination_wide: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Both UTF-16 buffers are null-terminated and alive for the call.
    let succeeded = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination_wide.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if succeeded == 0 {
        return Err(format!(
            "无法原子替换状态文件 {}：{}",
            destination.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn replace_file(source: &Path, destination: &Path) -> Result<(), String> {
    fs::rename(source, destination)
        .map_err(|error| format!("无法原子替换状态文件 {}：{error}", destination.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicU64 as TestAtomicU64, Ordering as TestOrdering};

    const MODEL_A: &str = "vendor/amber@1";
    const MODEL_B: &str = "vendor/indigo@2";
    static NEXT_TEST_DIR: TestAtomicU64 = TestAtomicU64::new(1);

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(label: &str) -> Self {
            let sequence = NEXT_TEST_DIR.fetch_add(1, TestOrdering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "relay-board-{label}-{}-{}-{sequence}",
                std::process::id(),
                now_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn model_value(id: &str, input: u64, output: u64) -> Value {
        json!({
            "id": id,
            "enabled": true,
            "input_per_million": input,
            "output_per_million": output
        })
    }

    fn sample_value(run: u64, model: &str, stage: &str, passed: bool) -> Value {
        json!({
            "run": run,
            "model": model,
            "stage": stage,
            "passed": passed
        })
    }

    fn write_json(path: &Path, value: &Value) {
        fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    }

    fn seed(dir: &TestDir, models: &[(&str, u64, u64)], per_stage: usize) {
        let model_values: Vec<Value> = models
            .iter()
            .map(|(id, input, output)| model_value(id, *input, *output))
            .collect();
        write_json(&dir.path.join("models.json"), &Value::Array(model_values));

        let mut samples = Vec::new();
        let mut run = INDEPENDENT_RUN_BASE;
        for (id, _, _) in models {
            for stage in ["Plan", "Investigate", "Implement", "Review"] {
                for _ in 0..per_stage {
                    samples.push(sample_value(run, id, stage, true));
                    run += 1;
                }
            }
        }
        write_json(
            &dir.path.join(ASSESSMENTS_FILE_NAME),
            &Value::Array(samples),
        );
    }

    fn seed_one(dir: &TestDir) {
        seed(dir, &[(MODEL_A, 0, 0)], 5);
    }

    fn open(dir: &TestDir) -> Board {
        Board::open_at(&dir.path).unwrap()
    }

    #[test]
    fn single_writer_reopen_keeps_pending_handoff_and_acceptance() {
        let dir = TestDir::new("reopen");
        seed_one(&dir);

        let mut board = open(&dir);
        let second = Board::open_at(&dir.path);
        assert!(second.is_err());
        let conflict = second.err().unwrap();
        assert!(conflict.contains("占用") || conflict.contains("锁定"));

        let id = board.create("明确目标 A").unwrap();
        assert_eq!(id, 1);
        board.apply(id, Action::Queue).unwrap();
        assert!(board.tasks()[0].status().contains("待回报"));
        let pending_history = board.tasks()[0].history();
        assert!(board.tasks()[0].details().contains("当时依据"));
        assert!(board.tasks()[0].details().contains("不自动运行"));
        drop(board);

        let mut reopened = open(&dir);
        assert_eq!(reopened.tasks().len(), 1);
        assert!(reopened.tasks()[0].status().contains("待回报"));
        assert!(!reopened.tasks()[0].status().contains("正在运行"));
        assert_eq!(reopened.tasks()[0].history(), pending_history);
        assert!(reopened.apply(id, Action::Accept).is_err());
        reopened
            .apply(id, Action::Record("人工拿回的实际结果".to_owned()))
            .unwrap();
        drop(reopened);

        let mut reopened_again = open(&dir);
        assert!(reopened_again.tasks()[0].status().contains("待验收"));
        assert_eq!(
            reopened_again.tasks()[0].rounds[0]
                .result
                .as_ref()
                .unwrap()
                .text,
            "人工拿回的实际结果"
        );
        reopened_again.apply(id, Action::Accept).unwrap();
        assert_eq!(reopened_again.samples.len(), 1);
        let history_after_accept = reopened_again.tasks()[0].history();
        let second_id = reopened_again.create("第二个任务").unwrap();
        assert_eq!(second_id, 2);
        drop(reopened_again);

        let final_board = open(&dir);
        assert_eq!(final_board.tasks().len(), 2);
        assert_eq!(final_board.samples.len(), 1);
        assert!(final_board.tasks()[0].status().contains("已验收通过"));
        assert!(final_board.tasks()[0].history().contains("验收通过"));
        assert!(
            final_board.tasks()[0]
                .history()
                .starts_with(history_after_accept.as_str())
        );
    }

    #[test]
    fn two_tasks_stay_isolated_and_share_only_global_run_numbers() {
        let dir = TestDir::new("isolated");
        seed_one(&dir);
        let mut board = open(&dir);

        let first = board.create("任务甲").unwrap();
        let second = board.create("任务乙").unwrap();
        board.prepare(first, Stage::Implement, false).unwrap();
        board.apply(first, Action::Queue).unwrap();
        board.prepare(second, Stage::Investigate, false).unwrap();
        board.apply(second, Action::Queue).unwrap();

        assert_eq!(board.tasks()[0].rounds[0].run, 1);
        assert_eq!(board.tasks()[1].rounds[0].run, 2);
        assert!(board.apply(second, Action::Queue).is_err());
        assert_eq!(board.tasks()[1].rounds.len(), 1);

        board.apply(first, Action::PauseEdits).unwrap();
        assert!(board.tasks()[0].edits_paused);
        assert!(board.tasks()[0].rounds[0].invalidation.is_some());
        assert!(!board.tasks()[1].edits_paused);
        assert!(board.tasks()[1].rounds[0].is_pending());
        assert!(board.tasks()[1].status().contains("待回报"));

        board
            .apply(second, Action::Record("乙的结果".to_owned()))
            .unwrap();
        board.apply(second, Action::Accept).unwrap();
        assert_eq!(board.samples.len(), 1);
        assert_eq!(board.samples[0].run, 2);
        assert!(board.tasks()[0].rounds[0].invalidation.is_some());
        assert_ne!(board.tasks()[0].goal, board.tasks()[1].goal);

        board.prepare(first, Stage::Investigate, false).unwrap();
        board.apply(first, Action::Queue).unwrap();
        assert_eq!(board.tasks()[0].rounds.len(), 2);
        assert_eq!(board.tasks()[0].rounds[1].run, 3);
        assert_eq!(board.tasks()[1].rounds[0].run, 2);
    }

    #[test]
    fn pause_invalidates_implementation_keeps_investigation_and_resume_does_not_resend() {
        let dir = TestDir::new("pause");
        seed_one(&dir);
        let mut board = open(&dir);
        let first = board.create("先明确实施").unwrap();
        board.prepare(first, Stage::Implement, false).unwrap();
        board.apply(first, Action::Queue).unwrap();

        board.apply(first, Action::PauseEdits).unwrap();
        let status = board.tasks()[0].status();
        assert!(status.contains("已失效"));
        assert!(status.contains("外部执行状态未确认"));
        assert!(board.tasks()[0].rounds[0].invalidation.is_some());
        assert!(board.prepare(first, Stage::Implement, false).is_err());
        assert!(
            board
                .apply(first, Action::Record("不能记录失效轮".to_owned()))
                .is_err()
        );

        board.prepare(first, Stage::Investigate, false).unwrap();
        board.apply(first, Action::Queue).unwrap();
        assert_eq!(board.tasks()[0].rounds[1].run, 2);
        board.apply(first, Action::PauseEdits).unwrap();
        assert!(board.tasks()[0].rounds[1].is_pending());
        let investigation_status = board.tasks()[0].status();
        assert!(investigation_status.contains("待回报"));
        assert!(investigation_status.contains("修改已暂停"));

        let second = board.create("另一项实施").unwrap();
        board.prepare(second, Stage::Implement, false).unwrap();
        board.apply(second, Action::Queue).unwrap();
        assert_eq!(board.tasks()[1].rounds[0].run, 3);
        board.apply(second, Action::PauseEdits).unwrap();
        assert!(board.tasks()[1].rounds[0].invalidation.is_some());
        let rounds_before_resume = board.tasks()[1].rounds.len();
        board.apply(second, Action::ResumeEdits).unwrap();
        assert!(!board.tasks()[1].edits_paused);
        assert_eq!(board.tasks()[1].rounds.len(), rounds_before_resume);
        assert!(!board.tasks()[1].status().contains("待回报"));
        assert!(board.tasks()[1].history().contains("不会自动重发"));
    }

    #[test]
    fn correction_preserves_old_goal_and_invalidates_pending_result() {
        let dir = TestDir::new("correct");
        seed_one(&dir);
        let mut board = open(&dir);
        let id = board.create("旧目标：排查预览").unwrap();
        board.prepare(id, Stage::Investigate, false).unwrap();
        board.apply(id, Action::Queue).unwrap();
        board
            .apply(id, Action::Record("旧结果仍保留".to_owned()))
            .unwrap();

        let new_goal = "新目标：只查丙型号";
        board
            .apply(id, Action::Correct(new_goal.to_owned()))
            .unwrap();
        let task = &board.tasks()[0];
        assert_eq!(task.goal, new_goal);
        assert_eq!(task.original_goal, "旧目标：排查预览");
        assert_eq!(task.rounds[0].goal, "旧目标：排查预览");
        assert!(task.rounds[0].invalidation.is_some());
        assert_eq!(task.rounds[0].result.as_ref().unwrap().text, "旧结果仍保留");
        assert!(task.status().contains("已失效"));
        assert!(board.samples.is_empty());
        assert!(board.apply(id, Action::Accept).is_err());
        assert!(board.samples.is_empty());

        let details = board.tasks()[0].details();
        assert!(details.contains("目标：新目标：只查丙型号"));
        assert!(details.contains("原始目标：旧目标：排查预览"));
        assert!(details.contains("旧结果仍保留"));
        assert!(details.contains("已失效"));
        let history = board.tasks()[0].history();
        assert!(history.contains("旧目标：排查预览"));
        assert!(history.contains(new_goal));
        assert!(!history.contains('\r'));

        board.prepare(id, Stage::Investigate, false).unwrap();
        board.apply(id, Action::Queue).unwrap();
        assert_eq!(board.tasks()[0].rounds.len(), 2);
        assert_eq!(board.tasks()[0].rounds[1].run, 2);
        assert_eq!(board.tasks()[0].rounds[1].goal, new_goal);
        assert_eq!(board.tasks()[0].rounds[0].goal, "旧目标：排查预览");
        let details_after_new_queue = board.tasks()[0].details();
        assert!(details_after_new_queue.contains("已失效，不纳入新目标"));
        assert!(details_after_new_queue.contains("旧结果仍保留"));
        board
            .apply(id, Action::Record("新结果".to_owned()))
            .unwrap();
        board.apply(id, Action::Accept).unwrap();
        assert_eq!(board.samples.len(), 1);
        assert_eq!(board.samples[0].run, 2);
        assert!(board.samples[0].passed);
    }

    #[test]
    fn record_and_acceptance_are_distinct_and_only_final_decision_counts_once() {
        let dir = TestDir::new("record");
        seed_one(&dir);
        let mut board = open(&dir);

        let overview = board.overview();
        assert!(overview.contains(&dir.path.display().to_string()));
        assert!(overview.contains("每百万 token 的微美元"));
        assert!(overview.contains("Queue"));
        assert!(overview.contains("外部执行状态未确认"));
        assert!(overview.contains("错误：无"));

        let first = board.create("需要人工验收的任务").unwrap();
        board.apply(first, Action::Queue).unwrap();
        assert!(board.tasks()[0].status().contains("待回报"));
        assert!(board.apply(first, Action::Accept).is_err());
        assert!(board.apply(first, Action::Reject).is_err());
        assert!(board.samples.is_empty());
        assert!(
            board
                .apply(first, Action::Record("   \r\n ".to_owned()))
                .is_err()
        );

        let raw_result = "第一行：实际产物\r\n第二行：验证输出\n第三行：未解决问题";
        board
            .apply(first, Action::Record(raw_result.to_owned()))
            .unwrap();
        assert!(board.tasks()[0].status().contains("待验收"));
        assert_eq!(
            board.tasks()[0].rounds[0].result.as_ref().unwrap().text,
            raw_result
        );
        assert!(board.samples.is_empty());
        assert!(
            board
                .apply(first, Action::Record("试图覆盖原文".to_owned()))
                .is_err()
        );
        assert_eq!(
            board.tasks()[0].rounds[0].result.as_ref().unwrap().text,
            raw_result
        );

        board.apply(first, Action::Accept).unwrap();
        assert_eq!(board.samples.len(), 1);
        assert_eq!(board.samples[0].run, 1);
        assert_eq!(board.samples[0].model, MODEL_A);
        assert_eq!(board.samples[0].stage, Stage::Plan);
        assert!(board.samples[0].passed);
        assert_eq!(
            board.tasks()[0].rounds[0].result.as_ref().unwrap().text,
            raw_result
        );
        assert!(
            board.tasks()[0].rounds[0]
                .adjudication
                .as_ref()
                .unwrap()
                .passed
        );
        assert!(board.tasks()[0].status().contains("已验收通过"));
        assert!(board.tasks()[0].details().contains(raw_result));
        assert!(board.tasks()[0].details().contains("Accept 通过"));
        assert!(!board.tasks()[0].history().contains('\r'));
        assert!(board.apply(first, Action::Accept).is_err());
        assert!(board.apply(first, Action::Reject).is_err());
        assert_eq!(board.samples.len(), 1);

        let second = board.create("被驳回的任务").unwrap();
        board.apply(second, Action::Queue).unwrap();
        board
            .apply(second, Action::Record("证据不足".to_owned()))
            .unwrap();
        assert_eq!(board.samples.len(), 1);
        board.apply(second, Action::Reject).unwrap();
        assert_eq!(board.samples.len(), 2);
        assert_eq!(board.samples[1].run, 2);
        assert!(!board.samples[1].passed);
        assert!(board.tasks()[1].status().contains("已验收驳回"));
        assert!(board.apply(second, Action::Reject).is_err());
        assert!(board.apply(second, Action::Accept).is_err());
        assert_eq!(board.samples.len(), 2);
    }

    #[test]
    fn corrupt_or_unsupported_state_is_refused_without_overwrite() {
        let dir = TestDir::new("corrupt");
        seed_one(&dir);
        let state_path = dir.path.join(STATE_FILE_NAME);

        let broken = b"{not valid json";
        fs::write(&state_path, broken).unwrap();
        let error = Board::open_at(&dir.path).err().unwrap();
        assert!(error.contains("拒绝覆盖") || error.contains("保持不变"));
        assert_eq!(fs::read(&state_path).unwrap(), broken.as_slice());

        let unsupported = br#"{"version":999}"#;
        fs::write(&state_path, unsupported).unwrap();
        let error = Board::open_at(&dir.path).err().unwrap();
        assert!(error.contains("版本 999"));
        assert_eq!(fs::read(&state_path).unwrap(), unsupported.as_slice());

        let malformed_fields = br#"{"version":2,"next_task_id":1,"tasks":"bad"}"#;
        fs::write(&state_path, malformed_fields).unwrap();
        let error = Board::open_at(&dir.path).err().unwrap();
        assert!(error.contains("字段损坏") || error.contains("拒绝覆盖"));
        assert_eq!(fs::read(&state_path).unwrap(), malformed_fields.as_slice());
    }

    #[test]
    fn model_removal_refreshes_advice_before_queue_and_keeps_old_handoff() {
        let dir = TestDir::new("removed");
        seed(&dir, &[(MODEL_A, 0, 0), (MODEL_B, 1_000_000, 1_000_000)], 5);
        let mut board = open(&dir);
        let first = board.create("需要先确认模型变化").unwrap();
        assert_eq!(
            board.tasks()[0].latest_suggestion.chosen.as_deref(),
            Some(MODEL_A)
        );

        write_json(
            &dir.path.join("models.json"),
            &Value::Array(vec![model_value(MODEL_B, 1_000_000, 1_000_000)]),
        );
        let error = board.apply(first, Action::Queue).unwrap_err();
        assert!(error.contains("建议已变化"));
        assert!(error.contains("未入队"));
        assert!(board.tasks()[0].rounds.is_empty());
        assert_eq!(
            board.tasks()[0].latest_suggestion.chosen.as_deref(),
            Some(MODEL_B)
        );
        assert!(!board.tasks()[0].status().contains("待回报"));
        assert!(board.tasks()[0].history().contains("入队前复核"));
        drop(board);

        let mut reopened = open(&dir);
        assert_eq!(
            reopened.tasks()[0].latest_suggestion.chosen.as_deref(),
            Some(MODEL_B)
        );
        assert!(reopened.tasks()[0].rounds.is_empty());
        reopened.apply(first, Action::Queue).unwrap();
        assert_eq!(reopened.tasks()[0].rounds.len(), 1);
        assert_eq!(reopened.tasks()[0].rounds[0].model, MODEL_B);
        let original_handoff = reopened.tasks()[0].details();

        let second = reopened.create("模型全部移除").unwrap();
        fs::remove_file(dir.path.join("models.json")).unwrap();
        let error = reopened.apply(second, Action::Queue).unwrap_err();
        assert!(error.contains("没有可用的模型候选"));
        assert!(reopened.tasks()[1].rounds.is_empty());
        assert_eq!(reopened.tasks()[1].latest_suggestion.chosen, None);
        assert!(reopened.tasks()[0].status().contains("待回报"));
        assert_eq!(reopened.tasks()[0].details(), original_handoff);
    }

    #[test]
    fn bad_assessment_or_model_file_disables_selection_but_keeps_history() {
        let dir = TestDir::new("anomaly");
        seed_one(&dir);
        let mut board = open(&dir);
        let id = board.create("保留历史").unwrap();
        board.apply(id, Action::Queue).unwrap();
        board
            .apply(id, Action::Record("人工结果".to_owned()))
            .unwrap();
        let history_before_refresh = board.tasks()[0].history();

        let bad_assessments =
            br#"[{"run":1,"model":"vendor/amber@1","stage":"Plan","passed":true}]"#;
        fs::write(dir.path.join(ASSESSMENTS_FILE_NAME), bad_assessments).unwrap();
        let error = board.refresh().unwrap_err();
        assert!(error.contains("2^63"));
        assert!(board.tasks()[0].status().contains("待验收"));
        assert!(
            board.tasks()[0]
                .history()
                .starts_with(history_before_refresh.as_str())
        );
        assert!(board.tasks()[0].history().contains("刷新"));
        assert_eq!(board.tasks()[0].latest_suggestion.chosen, None);
        let overview = board.overview();
        assert!(overview.contains("模型选择：已禁用"));
        assert!(overview.contains("2^63"));
        assert!(board.apply(id, Action::Accept).is_ok());
        assert_eq!(board.samples.len(), 1);
        assert!(board.tasks()[0].status().contains("已验收通过"));

        seed_one(&dir);
        board.refresh().unwrap();
        assert_eq!(
            board.tasks()[0].latest_suggestion.chosen.as_deref(),
            Some(MODEL_A)
        );
        assert!(board.overview().contains("模型选择：可用"));

        fs::write(dir.path.join("models.json"), b"{broken").unwrap();
        let error = board.refresh().unwrap_err();
        assert!(error.contains("模型池加载失败"));
        let overview = board.overview();
        assert!(overview.contains("模型选择：已禁用"));
        assert!(overview.contains("模型池加载失败"));
        assert!(board.tasks()[0].history().contains("人工记录结果"));
        assert!(board.tasks()[0].details().contains("人工结果"));
    }

    #[test]
    fn startup_with_bad_assessments_disables_selection_and_keeps_reopened_history() {
        let dir = TestDir::new("startup-bad-config");
        seed_one(&dir);
        let mut board = open(&dir);
        let id = board.create("先完成一次验收").unwrap();
        board.apply(id, Action::Queue).unwrap();
        board
            .apply(id, Action::Record("通过的人工记录".to_owned()))
            .unwrap();
        board.apply(id, Action::Accept).unwrap();
        let history = board.tasks()[0].history();
        let details = board.tasks()[0].details();
        drop(board);

        fs::write(
            dir.path.join(ASSESSMENTS_FILE_NAME),
            b"{\"not\":\"an array\"}",
        )
        .unwrap();
        let reopened = open(&dir);
        assert!(reopened.tasks()[0].status().contains("已验收通过"));
        assert_eq!(reopened.tasks()[0].history(), history);
        assert!(reopened.tasks()[0].details().contains("通过的人工记录"));
        assert_eq!(reopened.tasks()[0].latest_suggestion.chosen, None);
        let overview = reopened.overview();
        assert!(overview.contains("模型选择：已禁用"));
        assert!(overview.contains("独立评测加载失败"));
        assert!(!details.is_empty());
    }

    #[test]
    fn request_contract_review_exclude_budget_parser_and_sample_order() {
        let dir = TestDir::new("contract");
        seed_one(&dir);
        let mut board = open(&dir);
        let id = board.create("先实施再复核").unwrap();
        board.prepare(id, Stage::Implement, false).unwrap();
        board.apply(id, Action::Queue).unwrap();
        board
            .apply(id, Action::Record("实施结果".to_owned()))
            .unwrap();
        board.apply(id, Action::Accept).unwrap();
        board.prepare(id, Stage::Review, true).unwrap();

        let request = build_request(&board.tasks()[0], Some(0));
        assert_eq!(request.stage, Stage::Review);
        assert!(request.high_risk);
        assert_eq!(request.input_tokens, 4_000);
        assert_eq!(request.output_tokens, 1_000);
        assert_eq!(request.budget, Some(0));
        assert_eq!(request.exclude.as_deref(), Some(MODEL_A));
        assert!(board.tasks()[0].latest_suggestion.chosen.is_none());

        assert_eq!(parse_budget(None).unwrap(), None);
        assert_eq!(parse_budget(Some(OsString::from("0"))).unwrap(), Some(0));
        assert_eq!(
            parse_budget(Some(OsString::from("123456"))).unwrap(),
            Some(123_456)
        );
        assert!(parse_budget(Some(OsString::from(""))).is_err());
        assert!(parse_budget(Some(OsString::from("-1"))).is_err());
        assert!(parse_budget(Some(OsString::from("not-a-number"))).is_err());
        assert!(parse_budget(Some(OsString::from(" 100"))).is_err());

        let independent = Sample {
            run: INDEPENDENT_RUN_BASE,
            model: MODEL_A.to_owned(),
            stage: Stage::Plan,
            passed: true,
        };
        let local = Sample {
            run: 1,
            model: MODEL_A.to_owned(),
            stage: Stage::Plan,
            passed: false,
        };
        let combined = combined_samples(
            std::slice::from_ref(&independent),
            std::slice::from_ref(&local),
        );
        assert_eq!(combined.len(), 2);
        assert_eq!(combined[0].run, INDEPENDENT_RUN_BASE);
        assert_eq!(combined[1].run, 1);
        assert_eq!(combined[0].model, independent.model);
        assert_eq!(combined[1].model, local.model);
    }
}
