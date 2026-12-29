macro_rules! failing_merges {
    ($store:ty, $error:path) => {
        impl jidoka_factory_store::Merges for $store {
            fn try_lock_merge(
                &self,
                _: &str,
            ) -> Result<
                Option<Box<dyn jidoka_factory_store::MergeLock + '_>>,
                jidoka_factory_store::Error,
            > {
                Err($error())
            }
            fn merge_progress(
                &self,
                _: &str,
            ) -> Result<jidoka_factory_store::MergeProgress, jidoka_factory_store::Error> {
                Err($error())
            }
            fn unfinished_merges(
                &self,
                _: &str,
            ) -> Result<Vec<String>, jidoka_factory_store::Error> {
                Err($error())
            }
            fn merge_waits(
                &self,
                _: &str,
            ) -> Result<Vec<(String, String)>, jidoka_factory_store::Error> {
                Err($error())
            }
            fn save_merge(
                &self,
                _: &str,
                _: &jidoka_factory_store::MergeProgress,
                _: jidoka_factory_store::MergeEffect<'_>,
                _: i64,
            ) -> Result<bool, jidoka_factory_store::Error> {
                Err($error())
            }
            fn ensure_check_handoff(
                &self,
                _: &str,
                _: u64,
                _: &str,
                _: &str,
                _: &str,
                _: i64,
            ) -> Result<(), jidoka_factory_store::Error> {
                Err($error())
            }
            fn retire_check_handoffs(
                &self,
                _: &str,
                _: u64,
                _: Option<&str>,
                _: Option<&[String]>,
                _: i64,
            ) -> Result<(), jidoka_factory_store::Error> {
                Err($error())
            }
            fn ensure_merge_handoff(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: i64,
            ) -> Result<(), jidoka_factory_store::Error> {
                Err($error())
            }
            fn has_merge_handoff(
                &self,
                _: &str,
                _: &str,
            ) -> Result<bool, jidoka_factory_store::Error> {
                Err($error())
            }
            fn ensure_guarded_handoff(
                &self,
                _: &str,
                _: &str,
                _: u64,
                _: &str,
                _: &[String],
                _: &str,
                _: i64,
            ) -> Result<jidoka_factory_store::GuardedHandoff, jidoka_factory_store::Error> {
                Err($error())
            }
            fn retire_guarded_heads(
                &self,
                _: &str,
                _: u64,
                _: Option<&str>,
                _: i64,
            ) -> Result<(), jidoka_factory_store::Error> {
                Err($error())
            }
            fn clear_guarded_handoff(
                &self,
                _: &str,
                _: u64,
                _: &str,
                _: i64,
            ) -> Result<(), jidoka_factory_store::Error> {
                Err($error())
            }
            fn guarded_handoff(
                &self,
                _: jidoka_factory_store::MessageId,
            ) -> Result<Option<jidoka_factory_store::GuardedHandoff>, jidoka_factory_store::Error>
            {
                Err($error())
            }
            fn decide_guarded_handoff_as(
                &self,
                _: jidoka_factory_store::MessageId,
                _: &str,
                _: &jidoka_factory_store::GuardedActor,
                _: bool,
                _: i64,
            ) -> Result<jidoka_factory_store::Replied, jidoka_factory_store::Error> {
                Err($error())
            }
            fn forge_input_epoch(&self, _: &str) -> Result<u64, jidoka_factory_store::Error> {
                Err($error())
            }
            fn deliver_forge_input(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: &jidoka_factory_store::ForgeInputComment,
                _: &[jidoka_factory_store::ForgeInputComment],
                _: &[jidoka_factory_store::Inbox],
                _: &str,
                _: i64,
                _: u64,
            ) -> Result<bool, jidoka_factory_store::Error> {
                Err($error())
            }
            fn forge_input_resolved(
                &self,
                _: &str,
                _: &str,
                _: &jidoka_factory_store::ForgeInputComment,
            ) -> Result<bool, jidoka_factory_store::Error> {
                Err($error())
            }
            fn retire_missing_forge_inputs(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: &std::collections::BTreeMap<String, std::collections::BTreeSet<u64>>,
                _: i64,
                _: u64,
            ) -> Result<(), jidoka_factory_store::Error> {
                Err($error())
            }
            fn withdraw_forge_inputs(
                &self,
                _: &str,
                _: &str,
                _: i64,
            ) -> Result<(), jidoka_factory_store::Error> {
                Err($error())
            }
            fn resolve_native_forge_input(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: &[u64],
                _: i64,
                _: u64,
            ) -> Result<(), jidoka_factory_store::Error> {
                Err($error())
            }
            fn resolve_forge_input(
                &self,
                _: jidoka_factory_store::MessageId,
                _: &jidoka_factory_store::GuardedActor,
                _: i64,
            ) -> Result<(), jidoka_factory_store::Error> {
                Err($error())
            }
        }
    };
}
