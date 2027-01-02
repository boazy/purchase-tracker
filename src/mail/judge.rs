//! Has a judge model tell which emails may contain purchases, so that the slower and more
//! expensive chat model reads only those.

use crate::{config::Config, gateway::Gateway, rpc::Unavailable};
use eyre::{Result, eyre};
use serde_json::{Value, json};

/// Messages less likely than this to contain a purchase are skipped. It is low because a wrongly
/// skipped receipt goes unnoticed, while a needlessly read message only costs a little.
pub const UNLIKELY: f64 = 0.2;
/// Messages at least this likely to contain a purchase are read again if none was found.
pub const LIKELY: f64 = 0.5;

pub struct Judge {
    gateway: Gateway,
    model: String,
    missing: bool,
}

impl Judge {
    /// `None` if the config turns judging off.
    pub fn start(cfg: &Config) -> Result<Option<Self>> {
        let Some(model) = &cfg.mail_judge_model else {
            return Ok(None);
        };
        Ok(Some(Self {
            gateway: Gateway::start()?,
            model: model.clone(),
            missing: false,
        }))
    }

    /// How likely each message is to contain a purchase, or `None` if it could not be judged.
    ///
    /// All are judged at the same time but in separate requests, so that no message can
    /// influence the verdict on another.
    pub fn ask(&mut self, messages: Vec<Value>) -> Result<Vec<Option<f64>>> {
        let count = messages.len();
        if self.missing {
            return Ok(vec![None; count]);
        }
        let bodies = messages
            .into_iter()
            .map(|message| {
                json!({"model":self.model,"state":message,"questions":{"purchase":{
                    "type":"noul",
                    "instructions":"Does this email record something the recipient bought or paid for?",
                    "criteria":{
                        "true":"An order confirmation, receipt, invoice or payment notice for goods, food, software, a subscription, a ticket or a booking",
                        "false":"Anything else, such as an ad, a shipping update, a refund, a review request, or a card or bank statement"
                    }}}})
            })
            .collect();
        let replies = self.gateway.call("/v1/systemone", bodies)?;
        // The gateway answers 404 when no judge matches the name.
        if replies.iter().all(|reply| reply.status == 404) {
            eprintln!(
                "omp has no judge model for {:?}, so every message is read",
                self.model
            );
            self.missing = true;
            return Ok(vec![None; count]);
        }
        replies
            .into_iter()
            .map(|reply| {
                let verdict = reply.into_body().and_then(|body| {
                    body["answers"]["purchase"]["noul"]
                        .as_f64()
                        .ok_or_else(|| eyre!("the judge gave no verdict"))
                });
                match verdict {
                    Err(error) if error.is::<Unavailable>() => Err(error),
                    verdict => Ok(verdict.ok()),
                }
            })
            .collect()
    }
}
