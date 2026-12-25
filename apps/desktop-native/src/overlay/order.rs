//! Reorder only within one live toggle list. Keep the served page unchanged
//! until the source acknowledges the ordered set of enabled entries.
use super::*;

impl Row {
    pub fn sortable(&self) -> bool {
        self.item["kind"] == "toggle_list"
            && self.reason.is_empty()
            && self.item["orderable"] == true
            && self.item["entries"].as_array().is_some_and(|a| a.len() > 1)
    }
}

impl Live {
    pub(super) fn move_entry(&mut self, to: usize, commit: bool) -> Task<Msg> {
        if self.pending.is_some() || to == 0 || self.focus == 0 || self.menu.is_some() {
            return Task::none();
        }
        let Some(row) = self.current().filter(|r| r.sortable()) else {
            return Task::none();
        };
        let key = row.item["id"].clone();
        let mut base = 1;
        for group in &mut self.groups {
            let end = base + group.rows.len();
            if (base..end).contains(&self.focus)
                && (base..end).contains(&to)
                && group.rows[to - base].item["id"] == key
            {
                let moved = group.rows.remove(self.focus - base);
                group.rows.insert(to - base, moved);
                self.focus = to;
                break;
            }
            base = end;
        }
        if commit {
            return self.drop_entry();
        }
        self.reveal()
    }
    pub(super) fn drop_entry(&mut self) -> Task<Msg> {
        self.held = false;
        let Some(r) = self.current().filter(|r| r.sortable()) else {
            return Task::none();
        };
        let Some(key) = r.item["id"].as_str() else {
            return Task::none();
        };
        let id = r.id.clone();
        let ordered = self
            .rows()
            .filter(|row| row.item["id"] == key && row.value == true)
            .filter_map(|row| row.id.strip_prefix(key)?.strip_prefix('.'))
            .collect::<Vec<_>>();
        let task = if json!(ordered) != *fields::value(&r.item) {
            let write = Write {
                op: Op::Apply,
                args: json!({"hostId":"local","values":{(key):ordered}}),
            };
            self.begin(write, id)
        } else {
            Task::none()
        };
        self.rebuild();
        Task::batch([task, self.reveal()])
    }
}
