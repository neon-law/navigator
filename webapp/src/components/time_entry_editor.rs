//! Native dialog and shared fields for editing a Time Entry.

use dioxus::prelude::*;

use crate::project_billing::TimeEntryRow;

pub(crate) const PROJECT_EDIT_ACTIVITY_LIST: &str = "project-edit-activities";

/// A Project's time entry opens its prefilled editor through a native dialog command.
pub(crate) fn project_edit_drawer(
    dialog_id: &str,
    csrf: &str,
    return_to: &str,
    matter: Option<&str>,
    row: &TimeEntryRow,
) -> Element {
    let action = format!("/app/portal/time-entries/{}", row.id);
    let form = format!("{dialog_id}-form");
    rsx! {
        dialog { key: "{dialog_id}", id: "{dialog_id}", class: "matter-time-entry-dialog",
            "closedby": "any", "aria-labelledby": "{dialog_id}-title",
            div { class: "drawer-head",
                div {
                    h2 { id: "{dialog_id}-title", "Edit time entry" }
                    if let Some(matter) = matter { div { class: "muted", "{matter}" } }
                }
                button { class: "btn ghost x", r#type: "button", "command": "close",
                    "commandfor": "{dialog_id}", "aria-label": "Close", "×"
                }
            }
            form { class: "drawer-body", id: "{form}", method: "post", action: "{action}", autocomplete: "off",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                input { r#type: "hidden", name: "return_to", value: "{return_to}" }
                {time_entry_edit_fields(dialog_id, Some(row))}
            }
            div { class: "drawer-foot",
                details { class: "matter-time-entry-dialog__delete",
                    summary { class: "btn danger", "Delete entry" }
                    form { method: "post", action: "{action}/delete",
                        input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                        input { r#type: "hidden", name: "return_to", value: "{return_to}" }
                        button { class: "btn danger", r#type: "submit", "Confirm deletion" }
                    }
                }
                span { class: "grow" }
                button { class: "btn", r#type: "button", "command": "close", "commandfor": "{dialog_id}", "Cancel" }
                button { class: "btn primary", r#type: "submit", form: "{form}", "Save changes" }
            }
        }
    }
}

pub(crate) fn time_entry_edit_fields(prefix: &str, row: Option<&TimeEntryRow>) -> Element {
    let day = row.map(|row| row.performed_on.as_str());
    let activity = row.and_then(|row| row.activity.as_deref());
    let activity_list = if row.is_some() {
        PROJECT_EDIT_ACTIVITY_LIST
    } else {
        "activity-list"
    };
    let description = row.map_or("", |row| row.description.as_str());
    let hours = row.map(|row| crate::billing_entry::hours(i64::from(row.minutes)));
    rsx! {
        div { class: "row-2",
            div { label { class: "lbl", r#for: "{prefix}-day", "Date" }
                input { class: "field", r#type: "date", id: "{prefix}-day", name: "performed_on", required: true, value: day }
            }
            div { label { class: "lbl", r#for: "{prefix}-act", "Activity" }
                input { class: "field", id: "{prefix}-act", name: "activity", list: activity_list,
                    placeholder: "Pick or type your own", maxlength: 40, value: activity
                }
            }
        }
        div { label { class: "lbl", r#for: "{prefix}-desc", "Description" }
            textarea { class: "field", id: "{prefix}-desc", name: "description", maxlength: 2000, required: true,
                dangerous_inner_html: crate::components::escape_rcdata(description)
            }
        }
        div { label { class: "lbl", r#for: "{prefix}-hours", "Time (hours)" }
            input { class: "field num", id: "{prefix}-hours", name: "hours", inputmode: "decimal",
                style: "max-width:160px", required: true, maxlength: 32, value: hours, autofocus: row.is_some()
            }
            div { class: "help", "Tenths of an hour (6 minutes). Type 1.2, 1:15 or 75m; partial tenths round up." }
        }
        label { class: "toggle",
            input { r#type: "checkbox", id: "{prefix}-bill", name: "billable", checked: row.is_some_and(|row| row.billable) }
            span { class: "track" }
            "Billable"
        }
        div { class: "help", "The entry keeps the rate it was saved at. Its history keeps the earlier version, and once it is on an invoice it can no longer be edited or deleted." }
    }
}
