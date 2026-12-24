//! The run loop: one inbound message, from claim to release.
//!
//! The order is fixed and each step can stop the run: claim the lease, decide whether this is a
//! message an agent should answer at all, find the rows it is about, generate, check every number
//! against the knowledge base, and then either push a draft or escalate to a person. The lease is
//! released on every path, including the ones that fail, because a lease held by a crashed run is
//! work nobody can do until it expires.

use chrono::{DateTime, Utc};

use crate::draft::{DraftRequest, DEFAULT_DRAFT_TTL_MINUTES};
use crate::escalate::{escalation_for, Escalation, Reason};
use crate::kb::Kb;
use crate::model::{Model, ModelIdentity, VisionModel};
use crate::prompt::conversation_prompt;
use crate::validate::check_numbers;

/// One message waiting to be answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inbound {
    pub seq: u64,
    pub text: String,
    /// The image the customer sent, when there is one. A message with an image is answered only if
    /// the vision model can say what it is and the knowledge base matches; otherwise a person does.
    pub image: Option<Vec<u8>>,
}

impl Inbound {
    /// A text-only message.
    pub fn text(seq: u64, text: impl Into<String>) -> Self {
        Self {
            seq,
            text: text.into(),
            image: None,
        }
    }

    /// A message with a photo attached.
    pub fn with_image(seq: u64, text: impl Into<String>, image: Vec<u8>) -> Self {
        Self {
            seq,
            text: text.into(),
            image: Some(image),
        }
    }
}

/// Where drafts go.
pub trait DraftSink {
    fn push(&self, draft: DraftRequest) -> Result<(), String>;
}

/// The lease, as the run loop needs it.
pub trait LeasePort {
    /// Try to take the lease. `Ok(false)` means another device holds it.
    fn claim(&self, seq: u64) -> Result<bool, String>;
    fn release(&self, seq: u64) -> Result<(), String>;
}

/// Where escalations go: the person's screen.
pub trait EscalationSink {
    fn escalate(&self, escalation: Escalation) -> Result<(), String>;
}

/// What happened to one message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Another device held the lease, so this run did nothing.
    SkippedLeaseHeld,
    /// A draft was pushed.
    Drafted { id: String },
    /// A person has to answer this one.
    Escalated { reason: Reason },
}

/// What the vision model is asked. It describes; it does not answer, and it does not price.
pub const VISION_PROMPT: &str = "Describe this image in one short factual sentence. If it shows a furniture item, name the type of item and any product name, code or label you can read. Do not guess a price. If you cannot tell what it is, say so.";

/// Everything one run needs.
pub struct Runner<'a, M: Model, V: VisionModel, D: DraftSink, L: LeasePort, E: EscalationSink> {
    pub model: &'a M,
    /// The vision instance. It may be down; text drafts do not depend on it.
    pub vision: &'a V,
    pub drafts: &'a D,
    pub leases: &'a L,
    pub escalations: &'a E,
    pub account_id: String,
    pub prompt_version: String,
    pub ttl_minutes: i64,
}

impl<'a, M: Model, V: VisionModel, D: DraftSink, L: LeasePort, E: EscalationSink>
    Runner<'a, M, V, D, L, E>
{
    /// Answer one message, or decide that a person should.
    pub fn process(&self, inbound: &Inbound, kb: &Kb, now: DateTime<Utc>) -> Outcome {
        if !self.leases.claim(inbound.seq).unwrap_or(false) {
            return Outcome::SkippedLeaseHeld;
        }
        let outcome = self.answer(inbound, kb, now);
        // Release on every path: a lease held by a run that returned is work nobody can do.
        let _ = self.leases.release(inbound.seq);
        outcome
    }

    fn answer(&self, inbound: &Inbound, kb: &Kb, now: DateTime<Utc>) -> Outcome {
        // The KB here is the crate's own type; the prompt module's KB is built from the matched
        // rows, so a draft can only quote what retrieval handed it.
        if let Some(escalation) =
            escalation_for(&inbound.text, inbound.image.is_some(), &kb.as_prompt_kb())
        {
            let _ = self.escalations.escalate(escalation.clone());
            return Outcome::Escalated {
                reason: escalation.reason,
            };
        }

        // An image is described by the vision model, and the description is what gets matched. The
        // description never becomes the answer and never produces a price: it is only a query.
        let (query, vision) = match &inbound.image {
            None => (inbound.text.clone(), None),
            Some(image) => match self.vision.describe(image, VISION_PROMPT) {
                Ok(description) if !description.trim().is_empty() => (
                    format!("{}\n{}", inbound.text, description),
                    Some(self.vision.identity()),
                ),
                _ => {
                    // Down, or nothing useful: a person looks at the picture.
                    let escalation = Escalation {
                        reason: if self.vision.identity().id.is_empty() {
                            Reason::VisionUnavailable
                        } else {
                            Reason::VisionUnclear
                        },
                        message: inbound.text.clone(),
                    };
                    let _ = self.escalations.escalate(escalation);
                    return Outcome::Escalated {
                        reason: Reason::VisionUnclear,
                    };
                }
            },
        };

        let retrieval = kb.retrieve(&query);
        if !retrieval.clear {
            let escalation = Escalation {
                reason: Reason::OutsideKnowledge,
                message: inbound.text.clone(),
            };
            let _ = self.escalations.escalate(escalation);
            return Outcome::Escalated {
                reason: Reason::OutsideKnowledge,
            };
        }

        let rows: Vec<crate::kb::Row> = retrieval
            .rows
            .iter()
            .map(|(row, _)| (*row).clone())
            .collect();
        let prompt_kb = kb.as_prompt_kb();
        let mut prompt = conversation_prompt(&prompt_kb, &query);
        prompt.push_str("\n=== MATCHED ROWS ===\n");
        prompt.push_str(&kb.prompt_block(&rows));

        let body = match self.model.generate(&prompt) {
            Ok(body) if !body.trim().is_empty() => body,
            _ => {
                let escalation = Escalation {
                    reason: Reason::NoDraft,
                    message: inbound.text.clone(),
                };
                let _ = self.escalations.escalate(escalation);
                return Outcome::Escalated {
                    reason: Reason::NoDraft,
                };
            }
        };

        // The backstop: a number the KB does not contain never reaches a customer, whatever the
        // model did to produce it.
        let problems = check_numbers(&body, &prompt_kb);
        if let Some(problem) = problems.first() {
            let escalation = Escalation {
                reason: Reason::UnsupportedNumber,
                message: format!(
                    "{}\n\n[المسودة رُفضت: الرقم {} غير موجود في قاعدة المعرفة]",
                    inbound.text, problem.normalised
                ),
            };
            let _ = self.escalations.escalate(escalation);
            return Outcome::Escalated {
                reason: Reason::UnsupportedNumber,
            };
        }

        let model: ModelIdentity = self.model.identity();
        let draft = DraftRequest {
            account_id: self.account_id.clone(),
            reply_to_seq: inbound.seq,
            body,
            model,
            vision,
            prompt_version: self.prompt_version.clone(),
            kb: prompt_kb,
            // No number until there is something real to compute it from.
            confidence: None,
            generated_at: now,
            ttl_minutes: self.ttl_minutes,
        };
        let id = draft.id();
        if self.drafts.push(draft).is_err() {
            return Outcome::Escalated {
                reason: Reason::NoDraft,
            };
        }
        Outcome::Drafted { id }
    }
}

impl<'a, M: Model, V: VisionModel, D: DraftSink, L: LeasePort, E: EscalationSink>
    Runner<'a, M, V, D, L, E>
{
    /// A runner with the defaults the relay and the docs agree on.
    pub fn new(
        model: &'a M,
        vision: &'a V,
        drafts: &'a D,
        leases: &'a L,
        escalations: &'a E,
        account_id: impl Into<String>,
        prompt_version: impl Into<String>,
    ) -> Self {
        Self {
            model,
            vision,
            drafts,
            leases,
            escalations,
            account_id: account_id.into(),
            prompt_version: prompt_version.into(),
            ttl_minutes: DEFAULT_DRAFT_TTL_MINUTES,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kb::Kb;
    use crate::model::StubModel;
    use std::cell::RefCell;

    const CSV: &str = "code,name,price,sizes,colours,availability,delivery,notes\n\
K-100,كنبة ثلاثية,47000,200x90,رمادي,متاح,5 أيام,\n";

    #[derive(Default)]
    struct Drafts(RefCell<Vec<DraftRequest>>);
    impl DraftSink for Drafts {
        fn push(&self, draft: DraftRequest) -> Result<(), String> {
            self.0.borrow_mut().push(draft);
            Ok(())
        }
    }

    #[derive(Default)]
    struct Escalations(RefCell<Vec<Escalation>>);
    impl EscalationSink for Escalations {
        fn escalate(&self, escalation: Escalation) -> Result<(), String> {
            self.0.borrow_mut().push(escalation);
            Ok(())
        }
    }

    struct Lease {
        granted: bool,
        claimed: RefCell<Vec<u64>>,
        released: RefCell<Vec<u64>>,
    }
    impl Lease {
        fn new(granted: bool) -> Self {
            Self {
                granted,
                claimed: RefCell::default(),
                released: RefCell::default(),
            }
        }
    }
    impl LeasePort for Lease {
        fn claim(&self, seq: u64) -> Result<bool, String> {
            self.claimed.borrow_mut().push(seq);
            Ok(self.granted)
        }
        fn release(&self, seq: u64) -> Result<(), String> {
            self.released.borrow_mut().push(seq);
            Ok(())
        }
    }

    fn kb() -> Kb {
        Kb::from_csv(CSV).unwrap()
    }

    fn text_inbound(seq: u64, text: &str) -> Inbound {
        Inbound::text(seq, text)
    }

    #[test]
    fn a_clear_question_becomes_a_draft_with_its_provenance() {
        let model = StubModel::new("أهلاً، الكنبة الثلاثية بـ٤٧٠٠٠ جنيه والتسليم بعد 5 أيام.");
        let drafts = Drafts::default();
        let escalations = Escalations::default();
        let lease = Lease::new(true);
        let vision = crate::model::StubVision::new("");
        let runner = Runner::new(
            &model,
            &vision,
            &drafts,
            &lease,
            &escalations,
            "acc-1",
            "draft-v1",
        );

        let outcome = runner.process(&text_inbound(7, "كنبة ثلاثية كام؟"), &kb(), Utc::now());

        assert!(matches!(outcome, Outcome::Drafted { .. }));
        let pushed = drafts.0.borrow();
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].reply_to_seq, 7);
        assert_eq!(pushed[0].kb.version, kb().version());
        assert_eq!(pushed[0].prompt_version, "draft-v1");
        assert!(pushed[0].confidence.is_none());
        // The lease is released on the happy path too.
        assert_eq!(*lease.released.borrow(), vec![7]);
    }

    #[test]
    fn an_invented_price_never_becomes_a_draft() {
        // The model writes a price that is not in the KB, in Arabic-Indic digits.
        let model = StubModel::new("السعر ٥٧٠٠٠ جنيه");
        let drafts = Drafts::default();
        let escalations = Escalations::default();
        let lease = Lease::new(true);
        let vision = crate::model::StubVision::new("");
        let runner = Runner::new(
            &model,
            &vision,
            &drafts,
            &lease,
            &escalations,
            "acc-1",
            "draft-v1",
        );

        let outcome = runner.process(&text_inbound(8, "كنبة ثلاثية كام؟"), &kb(), Utc::now());

        assert_eq!(
            outcome,
            Outcome::Escalated {
                reason: Reason::UnsupportedNumber
            }
        );
        assert!(drafts.0.borrow().is_empty());
        assert_eq!(escalations.0.borrow().len(), 1);
        assert_eq!(*lease.released.borrow(), vec![8]);
    }

    #[test]
    fn a_lease_held_by_another_device_means_no_work() {
        let model = StubModel::new("أي رد");
        let drafts = Drafts::default();
        let escalations = Escalations::default();
        let lease = Lease::new(false);
        let vision = crate::model::StubVision::new("");
        let runner = Runner::new(
            &model,
            &vision,
            &drafts,
            &lease,
            &escalations,
            "acc-1",
            "draft-v1",
        );

        let outcome = runner.process(&text_inbound(9, "كنبة ثلاثية كام؟"), &kb(), Utc::now());
        assert_eq!(outcome, Outcome::SkippedLeaseHeld);
        assert!(drafts.0.borrow().is_empty());
        assert!(escalations.0.borrow().is_empty());
    }

    #[test]
    fn a_photo_escalates_instead_of_being_skipped() {
        let model = StubModel::new("أي رد");
        let drafts = Drafts::default();
        let escalations = Escalations::default();
        let lease = Lease::new(true);
        let vision = crate::model::StubVision::new("");
        let runner = Runner::new(
            &model,
            &vision,
            &drafts,
            &lease,
            &escalations,
            "acc-1",
            "draft-v1",
        );

        let outcome = runner.process(
            &Inbound::with_image(10, "عايز ده", vec![1, 2, 3]),
            &kb(),
            Utc::now(),
        );
        assert_eq!(
            outcome,
            Outcome::Escalated {
                reason: Reason::VisionUnclear
            }
        );
        assert_eq!(*lease.released.borrow(), vec![10]);
    }

    #[test]
    fn an_image_the_vision_model_can_name_becomes_a_draft() {
        // The vision model says what it is; the description is only the query, and the price still
        // comes from the matched KB row and passes the number check.
        let model = StubModel::new("الكنبة الثلاثية بـ٤٧٠٠٠ جنيه");
        let drafts = Drafts::default();
        let escalations = Escalations::default();
        let lease = Lease::new(true);
        let vision = crate::model::StubVision::new("كنبة ثلاثية رمادية بمسندين");
        let runner = Runner::new(
            &model,
            &vision,
            &drafts,
            &lease,
            &escalations,
            "acc-1",
            "draft-v1",
        );

        let outcome = runner.process(
            &Inbound::with_image(12, "عايز ده", vec![9, 9, 9]),
            &kb(),
            Utc::now(),
        );
        assert!(matches!(outcome, Outcome::Drafted { .. }));
        let pushed = drafts.0.borrow();
        assert_eq!(pushed.len(), 1);
        // Which model saw the image is on the draft, the same way the text model is.
        let recorded = pushed[0].vision.as_ref().expect("vision identity recorded");
        assert_eq!(recorded.id, "stub-vision");
    }

    #[test]
    fn a_vision_server_that_is_down_does_not_block_text_drafts() {
        let model = StubModel::new("الكنبة الثلاثية بـ٤٧٠٠٠ جنيه");
        let drafts = Drafts::default();
        let escalations = Escalations::default();
        let lease = Lease::new(true);
        let vision = crate::model::StubVision::unavailable();
        let runner = Runner::new(
            &model,
            &vision,
            &drafts,
            &lease,
            &escalations,
            "acc-1",
            "draft-v1",
        );

        // An image escalates rather than blocking.
        let image = runner.process(
            &Inbound::with_image(13, "عايز ده", vec![1]),
            &kb(),
            Utc::now(),
        );
        assert_eq!(
            image,
            Outcome::Escalated {
                reason: Reason::VisionUnclear
            }
        );

        // A text message still drafts while the vision server is down.
        let text = runner.process(&text_inbound(14, "كنبة ثلاثية كام؟"), &kb(), Utc::now());
        assert!(matches!(text, Outcome::Drafted { .. }));
        assert_eq!(drafts.0.borrow().len(), 1);
    }

    #[test]
    fn a_question_the_kb_cannot_answer_escalates() {
        let model = StubModel::new("أي رد");
        let drafts = Drafts::default();
        let escalations = Escalations::default();
        let lease = Lease::new(true);
        let vision = crate::model::StubVision::new("");
        let runner = Runner::new(
            &model,
            &vision,
            &drafts,
            &lease,
            &escalations,
            "acc-1",
            "draft-v1",
        );

        let outcome = runner.process(&text_inbound(11, "هل عندكم نجف؟"), &kb(), Utc::now());
        assert_eq!(
            outcome,
            Outcome::Escalated {
                reason: Reason::OutsideKnowledge
            }
        );
        assert!(drafts.0.borrow().is_empty());
    }
}
