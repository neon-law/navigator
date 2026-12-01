//! Each house brand's public marketing-page copy, loaded from
//! `locales/en/<brand-key>/`.
//!
//! The words live in the English catalog. This module keeps the page
//! constructors the router calls and the advertising guards that read them.
//! Editing published copy is a YAML change; these functions stay as the
//! typed load.

use webapp::marketing_page::PageContent;

use crate::locales;

/// `/legal-aid` — hosted Navigator for legal aid organizations, the
/// workshops, and self-hosting. See `locales/en/neon/legal-aid.yaml`.
pub fn legal_aid(branding: &views::brand::Branding) -> PageContent {
    locales::legal_aid(branding)
}

/// `/lawyers` — the connected Project, CLI, and workshops for lawyers and
/// firms. See `locales/en/neon/lawyers.yaml`.
pub fn lawyers(branding: &views::brand::Branding) -> PageContent {
    locales::lawyers(branding)
}

/// `/services` — the published schedule. See this brand's `services.yaml`.
pub fn legal_services(branding: &views::brand::Branding) -> PageContent {
    locales::legal_services(branding)
}

/// A brand's catalogued plain-language explainer.
pub fn explainer(branding: &views::brand::Branding, stem: &str) -> PageContent {
    locales::explainer(branding, stem)
}

/// A brand's own practice-area page (`/car-accidents` on Cyber Injury Law).
/// See `locales/en/cyber-injury-law/` and
/// `views::brand::BrandKey::practice_pages`.
pub fn practice_page(branding: &views::brand::Branding, stem: &str) -> PageContent {
    locales::practice_page(branding, stem)
}

/// `/delete-your-debt` — Neon's own gateway to the DeleteYourDebt.com
/// practice. See `locales/en/neon/gateway-delete-your-debt.yaml`.
pub fn delete_your_debt_gateway(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::delete_your_debt_gateway(branding, deployment_host)
}

/// `/delete-your-data` — Neon's own gateway to the DeleteYourData.com
/// practice. See `locales/en/neon/gateway-delete-your-data.yaml`.
pub fn delete_your_data_gateway(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::delete_your_data_gateway(branding, deployment_host)
}

/// `/immigration` — Neon's own gateway to the Abhaya Immigration practice.
/// See `locales/en/neon/gateway-immigration.yaml`.
pub fn immigration_gateway(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::immigration_gateway(branding, deployment_host)
}

/// `/immigration/family-green-cards` — Abhaya Immigration's family-petition
/// and marriage-based green-card page. See
/// `locales/en/neon/immigration-family-green-cards.yaml`.
pub fn immigration_family_green_cards(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::immigration_family_green_cards(branding, deployment_host)
}

/// `/immigration/citizenship` — Abhaya Immigration's naturalization page. See
/// `locales/en/neon/immigration-citizenship.yaml`.
pub fn immigration_citizenship(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::immigration_citizenship(branding, deployment_host)
}

/// `/immigration/employment-visas` — Abhaya Immigration's employment-visa
/// page. See `locales/en/neon/immigration-employment-visas.yaml`.
pub fn immigration_employment_visas(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::immigration_employment_visas(branding, deployment_host)
}

/// `/immigration/consular-processing` — Abhaya Immigration's
/// consular-processing page. See
/// `locales/en/neon/immigration-consular-processing.yaml`.
pub fn immigration_consular_processing(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::immigration_consular_processing(branding, deployment_host)
}

/// `/immigration/uscis-notices` — Abhaya Immigration's page on responding
/// to USCIS notices. See `locales/en/neon/immigration-uscis-notices.yaml`.
pub fn immigration_uscis_notices(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::immigration_uscis_notices(branding, deployment_host)
}

/// `/immigration/humanitarian-relief` — Abhaya Immigration's page on
/// humanitarian relief. See
/// `locales/en/neon/immigration-humanitarian-relief.yaml`.
pub fn immigration_humanitarian_relief(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::immigration_humanitarian_relief(branding, deployment_host)
}

/// `/immigration/removal-defense` — Abhaya Immigration's immigration-court
/// defense page. See `locales/en/neon/immigration-removal-defense.yaml`.
pub fn immigration_removal_defense(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::immigration_removal_defense(branding, deployment_host)
}

/// `/immigration/free-support` — Abhaya Immigration's free-support hub. See
/// `locales/en/neon/immigration-free-support.yaml`.
pub fn immigration_free_support(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::immigration_free_support(branding, deployment_host)
}

/// `/estate-planning` — Neon's own gateway to the Vesta Estate Planning
/// practice. See `locales/en/neon/gateway-estate-planning.yaml`.
pub fn estate_planning_gateway(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::estate_planning_gateway(branding, deployment_host)
}

/// `/accidents` — Neon's own gateway to the Misericordia Injury Law
/// practice. See `locales/en/neon/gateway-accidents.yaml`.
pub fn accidents_gateway(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::accidents_gateway(branding, deployment_host)
}

/// `/divorce` — Neon's own gateway to the Daybridge Divorce Law practice.
/// See `locales/en/neon/gateway-divorce.yaml`.
pub fn divorce_gateway(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> PageContent {
    locales::divorce_gateway(branding, deployment_host)
}

/// The regulated claims on the firm's public pages.
///
/// `/services` is the firm's, so the copy and the guards that
/// hold its claims in place live in the binary that publishes them rather than
/// in the application underneath.
#[cfg(test)]
mod firm_copy_tests {
    use webapp::marketing_page::{Band, Paragraph};

    /// Hosted Navigator is offered only to legal aid organizations: the one
    /// price card lives on `/legal-aid`, and no other Neon page prices it.
    #[test]
    fn hosted_navigator_is_priced_only_for_legal_aid_organizations() {
        let pricing_cards = |page: webapp::marketing_page::PageContent| {
            page.bands
                .into_iter()
                .filter_map(|band| match band {
                    Band::Cards {
                        pricing_style: true,
                        items,
                        ..
                    } => Some(items),
                    _ => None,
                })
                .flatten()
                .collect::<Vec<_>>()
        };
        let branding = &views::brand::DEFAULT_BRANDING;
        let cards = pricing_cards(super::legal_aid(branding));
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].title, "Legal aid organizations");
        assert_eq!(cards[0].chips.len(), 1);
        assert!(cards[0]
            .cadence
            .as_deref()
            .is_some_and(|c| c.contains("model tokens")));
        assert!(pricing_cards(crate::locales::neon_home(branding, None)).is_empty());
    }

    /// Every string the services band puts in front of a reader: the
    /// heading, the search chrome, the empty state, and each service's name,
    /// category, fee, period, scope, and the two regulated badges.
    ///
    /// The keywords are absent because they are search metadata a reader never
    /// sees; `audience` is absent for the same reason. A guard reading this
    /// text is reading the page, not the data behind it.
    fn services_text(services: &webapp::services_search::ServicesBand) -> String {
        let entries = services
            .services
            .iter()
            .map(|service| {
                let mut badges = String::new();
                if service.members_only {
                    badges.push_str(&services.members_badge);
                    badges.push(' ');
                }
                if service.state_fee {
                    badges.push_str(&services.state_fee_badge);
                }
                let package = service.package.as_ref().map_or_else(String::new, |quote| {
                    format!("{} {}", services.package_badge, quote.members.join(" "))
                });
                let plan_price = service
                    .plan_price
                    .as_ref()
                    .map_or_else(String::new, |price| {
                        format!("{} {}", price.plan, price.amount)
                    });
                format!(
                    "{} {} {} {} {} {} {} {badges} {package} {plan_price}",
                    service.item,
                    service.name,
                    service.category,
                    service.fee.as_deref().unwrap_or_default(),
                    service.period,
                    service.blurb,
                    service.includes.join(" "),
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let description = services.description.clone().unwrap_or_default();
        format!(
            "{} {} {description} {} {} {} {} {} {} {} {} {} {entries}",
            services.overline,
            services.heading,
            services.search_label,
            services.search_placeholder,
            services.submit_label,
            services.fee_label,
            services.includes_label,
            services.package_badge,
            services.package_members_label,
            services.empty,
            services.empty_help,
        )
    }

    fn paragraphs(body: &[Paragraph]) -> String {
        body.iter()
            .flat_map(|p| p.iter().map(|r| r.text.clone()))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Read every published download field into the copy guards below.
    fn downloads_text(band: &Band) -> String {
        let Band::Downloads {
            overline,
            heading,
            description,
            version,
            archive_label,
            items,
            package,
            ..
        } = band
        else {
            unreachable!("downloads_text receives a downloads band")
        };
        let boxes = items
            .iter()
            .map(|d| format!("{} {} {}", d.label, d.detail, d.filename))
            .collect::<Vec<_>>()
            .join(" ");
        let package = package.as_ref().map_or_else(String::new, |p| {
            format!(
                "{} {} {}",
                p.heading,
                paragraphs(&p.body),
                p.commands.join(" ")
            )
        });
        let description = description.clone().unwrap_or_default();
        format!("{overline} {heading} {description} {version} {archive_label} {boxes} {package}")
    }

    /// Every word of prose a band renders, flattened. Titles, leads, overlines,
    /// descriptions, chips, and card bodies all count: a reader does not
    /// distinguish the struct field a claim arrived in, so a regulated claim (a
    /// rate, a turnaround promise, a comparative superlative) in any field must
    /// reach every guard in this module. A guard that reads only some of the
    /// page reports green on the half it cannot see.
    fn band_text(band: &Band) -> String {
        match band {
            Band::Photos(items) => items.iter().map(|item| item.alt.as_str()).collect::<Vec<_>>().join(" "),
            Band::Enrollment { heading, body, steps, next_label, back_label, submit_label, booking_label, booking_body, .. } =>
                format!("{heading} {body} {} {next_label} {back_label} {submit_label} {booking_label} {booking_body}", steps.join(" ")),

            Band::Statement {
                heading,
                lead,
                body,
            } => format!("{heading} {lead} {}", paragraphs(body)),
            Band::Cards { .. } => cards_text(band),
            Band::Video {
                overline,
                heading,
                description,
                label,
                ..
            } => format!(
                "{overline} {heading} {} {label}",
                description.clone().unwrap_or_default()
            ),
            Band::Steps { .. } => steps_text(band),
            Band::ProjectNetwork {
                overline,
                heading,
                description,
                left,
                right,
                mcp_tools,
                agentic_coding_tools,
                saas_tools,
                ..
            } => {
                let nodes = left
                    .iter()
                    .chain(right)
                    .map(|node| format!("{} {}", node.label, node.detail))
                    .collect::<Vec<_>>()
                    .join(" ");
                let description = description.clone().unwrap_or_default();
                format!(
                    "{overline} {heading} {description} {nodes} {} {} {}",
                    mcp_tools.join(" "),
                    agentic_coding_tools.join(" "),
                    saas_tools.join(" ")
                )
            }
            Band::AppPreview { .. } => app_preview_text(band),
            Band::Downloads { .. } => downloads_text(band),
            Band::Services(services) => services_text(services),
            Band::Stats { .. } => stats_text(band),
            Band::Testimonials { .. } => testimonials_text(band),
            Band::Cta { heading, body, .. } => {
                format!("{heading} {}", body.clone().unwrap_or_default())
            }
        }
    }

    /// Every word of prose a Cards band renders, flattened.
    fn cards_text(band: &Band) -> String {
        let Band::Cards {
            overline,
            heading,
            description,
            items,
            ..
        } = band
        else {
            unreachable!("cards_text is only called on Band::Cards")
        };
        let cards = items
            .iter()
            .map(|c| format!("{} {} {}", c.title, c.chips.join(" "), paragraphs(&c.body)))
            .collect::<Vec<_>>()
            .join(" ");
        let description = description.clone().unwrap_or_default();
        format!("{overline} {heading} {description} {cards}")
    }

    /// Every word of prose a Steps band renders, flattened.
    fn steps_text(band: &Band) -> String {
        let Band::Steps {
            overline,
            heading,
            description,
            items,
            ..
        } = band
        else {
            unreachable!("steps_text is only called on Band::Steps")
        };
        let steps = items
            .iter()
            .map(|s| format!("{} {}", s.title, paragraphs(&s.body)))
            .collect::<Vec<_>>()
            .join(" ");
        let description = description.clone().unwrap_or_default();
        format!("{overline} {heading} {description} {steps}")
    }

    /// Every word of prose a Stats band renders, flattened. The qualifier is
    /// the part of a stat a regulator reads, so it belongs in the flattened
    /// text the guards scan.
    fn stats_text(band: &Band) -> String {
        let Band::Stats {
            overline,
            heading,
            description,
            items,
            ..
        } = band
        else {
            unreachable!("stats_text is only called on Band::Stats")
        };
        let stats = items
            .iter()
            .map(|s| format!("{} {} {}", s.value, s.label, s.note))
            .collect::<Vec<_>>()
            .join(" ");
        let description = description.clone().unwrap_or_default();
        format!("{overline} {heading} {description} {stats}")
    }

    /// Every word of prose a Testimonials band renders, flattened.
    fn testimonials_text(band: &Band) -> String {
        let Band::Testimonials {
            overline,
            heading,
            description,
            items,
            ..
        } = band
        else {
            unreachable!("testimonials_text is only called on Band::Testimonials")
        };
        let reviews = items
            .iter()
            .map(|t| format!("{} {} {}", t.author, t.when, t.body))
            .collect::<Vec<_>>()
            .join(" ");
        let description = description.clone().unwrap_or_default();
        format!("{overline} {heading} {description} {reviews}")
    }

    fn app_preview_text(band: &Band) -> String {
        let Band::AppPreview {
            overline,
            heading,
            description,
            app_name,
            app_subtitle,
            price,
            checks_heading,
            checks,
            android_heading,
            android_items,
            app_store_label,
            play_store_label,
            availability,
            ..
        } = band
        else {
            return String::new();
        };
        let checks = checks
            .iter()
            .chain(android_items)
            .map(|check| format!("{} {}", check.title, check.detail))
            .collect::<Vec<_>>()
            .join(" ");
        let description = description.clone().unwrap_or_default();
        format!(
            "{overline} {heading} {description} {app_name} {app_subtitle} {price} \
             {checks_heading} {android_heading} {checks} {app_store_label} {play_store_label} \
             {availability}"
        )
    }

    /// Bands the published catalogs do not use still flatten the words a reader would see.
    #[test]
    fn unpublished_band_shapes_flatten_the_words_a_reader_sees() {
        use webapp::components::StatEntry;
        use webapp::marketing_page::{AppCheck, TestimonialEntry};
        use webapp::services_search::{PlanPrice, Service, ServicePackageQuote, ServicesBand};

        let service = Service {
            item: "100".into(),
            name: "Formation".into(),
            category: "Start a business".into(),
            fee: Some("$500".into()),
            period: "flat".into(),
            blurb: "File the company.".into(),
            includes: vec!["filing".into()],
            members_only: true,
            state_fee: true,
            package: Some(ServicePackageQuote {
                members: vec!["operating agreement".into()],
            }),
            plan_price: Some(PlanPrice {
                amount: "$100".into(),
                plan: "aid".into(),
            }),
            ..Service::default()
        };
        let services = band_text(&Band::Services(Box::new(ServicesBand {
            overline: "Services".into(),
            heading: "Schedule".into(),
            description: Some("Published fees.".into()),
            search_label: "Search services".into(),
            search_placeholder: "Search".into(),
            submit_label: "Search".into(),
            fee_label: "Fee".into(),
            includes_label: "Includes".into(),
            package_badge: "Package".into(),
            package_members_label: "Includes".into(),
            members_badge: "Members".into(),
            state_fee_badge: "State fee".into(),
            empty: "No match".into(),
            empty_help: "Try another word.".into(),
            services: vec![service],
            ..ServicesBand::default()
        })));
        assert!(services.contains("Members"));
        assert!(services.contains("State fee"));
        assert!(services.contains("Package operating agreement"));
        assert!(services.contains("aid $100"));

        let stats = band_text(&Band::Stats {
            anchor: "stats".into(),
            overline: "Practice".into(),
            heading: "At a glance".into(),
            description: Some("With the qualifier.".into()),
            items: vec![StatEntry {
                value: "12".into(),
                label: "matters".into(),
                note: "open this year".into(),
            }],
        });
        assert!(stats.contains("12 matters open this year"));

        let reviews = band_text(&Band::Testimonials {
            anchor: "reviews".into(),
            overline: "Clients".into(),
            heading: "What they said".into(),
            description: None,
            items: vec![TestimonialEntry {
                author: "A. Client".into(),
                when: "2026".into(),
                body: "The firm wrote back.".into(),
            }],
        });
        assert!(reviews.contains("A. Client 2026 The firm wrote back."));

        let preview = band_text(&Band::AppPreview {
            anchor: "app".into(),
            overline: "App".into(),
            heading: "On the phone".into(),
            description: Some("The listing.".into()),
            app_name: "Navigator".into(),
            app_subtitle: "for the firm".into(),
            price: "Included".into(),
            install_label: "Install".into(),
            checks_heading: "It checks".into(),
            checks: vec![AppCheck {
                title: "Deadlines".into(),
                detail: "on the matter".into(),
            }],
            android_heading: "Android".into(),
            android_items: vec![AppCheck {
                title: "Inbox".into(),
                detail: "for the lawyer".into(),
            }],
            app_store_label: "App Store".into(),
            play_store_label: "Play".into(),
            availability: "For clients of the firm.".into(),
        });
        assert!(preview.contains("Deadlines on the matter"));
        assert!(preview.contains("Inbox for the lawyer"));
        assert!(preview.contains("For clients of the firm."));
    }

    fn page_text(bands: &[Band]) -> String {
        bands.iter().map(band_text).collect::<Vec<_>>().join(" ")
    }

    /// The `/delete-your-debt` gateway names the destination and the firm
    /// behind it, and its CTA is a destination-named handoff — never a claim
    /// that Neon itself provides `PandA` Law's services.
    #[test]
    fn the_delete_your_debt_gateway_names_the_destination_and_the_firm() {
        let content = super::delete_your_debt_gateway(&views::brand::DEFAULT_BRANDING, None);
        let text = format!(
            "{} {} {} {} {}",
            content.title,
            content.tagline,
            content.hero_lead,
            content.meta_description,
            page_text(&content.bands)
        );
        assert!(
            text.contains("DeleteYourDebt.com"),
            "the gateway names the destination by its proper name: {text}"
        );
        assert!(
            text.contains("Guieb & Shook P.C."),
            "the gateway names Guieb & Shook P.C. as the firm behind the destination: {text}"
        );
        let cta = content
            .hero_cta
            .as_ref()
            .expect("the gateway has a hero CTA");
        assert_eq!(cta.label, "Visit DeleteYourDebt.com");
    }

    /// The gateway introduces the service without promising a debt outcome.
    #[test]
    fn the_delete_your_debt_gateway_makes_no_outcome_promise() {
        let content = super::delete_your_debt_gateway(&views::brand::DEFAULT_BRANDING, None);
        let text = format!(
            "{} {} {} {} {}",
            content.title,
            content.tagline,
            content.hero_lead,
            content.meta_description,
            page_text(&content.bands)
        )
        .to_lowercase();
        for promise in [
            "we guarantee",
            "guaranteed result",
            "erase your debt",
            "erase debt",
            "delete your debt",
            "eliminate your debt",
            "reduce what you owe",
            "settle your debt",
            "negotiate your balance",
            "pennies on the dollar",
        ] {
            assert!(
                !text.contains(promise),
                "the gateway promises {promise:?}: {text}"
            );
        }
        assert!(
            text.contains("no result is promised"),
            "the outcome disclaimer survives: {text}"
        );
    }

    /// The connected-Project diagram names the Project's work surfaces.
    #[test]
    fn the_lawyers_page_maps_connected_project_surfaces() {
        let content = crate::locales::lawyers(&views::brand::DEFAULT_BRANDING);
        let diagram = content
            .bands
            .iter()
            .find_map(|band| match band {
                Band::ProjectNetwork {
                    left,
                    right,
                    mcp_tools,
                    agentic_coding_tools,
                    saas_tools,
                    ..
                } => Some((left, right, mcp_tools, agentic_coding_tools, saas_tools)),
                _ => None,
            })
            .expect("the lawyers page renders its connected-Project diagram");

        let left_labels: Vec<&str> = diagram.0.iter().map(|node| node.label.as_str()).collect();
        assert_eq!(
            left_labels,
            [
                "Internal Slack",
                "Internal Notion",
                "Project repository",
                "Matter Pages"
            ]
        );
        let right_labels: Vec<&str> = diagram.1.iter().map(|node| node.label.as_str()).collect();
        assert_eq!(
            right_labels,
            [
                "Shared Slack",
                "Per-Project Inbox",
                "Google Drive folder",
                "Shared Notion"
            ]
        );
        assert!(diagram.0[2].detail.contains("Git history"));
        assert!(diagram.0[3].detail.contains("declared in navigator.yaml"));
        assert_eq!(diagram.1[2].detail, "Large document intake");
        assert_eq!(
            diagram.1[3].detail,
            "Share working pages and notes with a client."
        );
        let mcp_tools: Vec<&str> = diagram.2.iter().map(String::as_str).collect();
        assert_eq!(
            mcp_tools,
            ["Court Listener", "Descrybe", "Exa", "Midpage", "Perplexity"]
        );
        let agentic_coding_tools: Vec<&str> = diagram.3.iter().map(String::as_str).collect();
        assert_eq!(
            agentic_coding_tools,
            ["Antigravity", "Claude Code", "Codex", "Cursor"]
        );
        let saas_tools: Vec<&str> = diagram.4.iter().map(String::as_str).collect();
        assert_eq!(
            saas_tools,
            [
                "Descript",
                "DocuSign",
                "Google Workspace",
                "Linear",
                "Mercury",
                "Postgres",
                "Apache AGE",
                "DBOS",
                "Twilio",
                "Stripe"
            ]
        );
    }

    /// The version-control case is argued without a claim the firm cannot
    /// substantiate.
    ///
    /// This is the guard the drafting of that section needed. The thesis it came
    /// from called version control "the most token-efficient way to write legal
    /// documents over time" — a superlative no one can defend under RPC 7.1, on
    /// a page that is lawyer advertising in California, Nevada, and Washington.
    /// The page makes the substantiable claim instead: a revision costs the
    /// change rather than the whole document.
    ///
    /// The banned list is a floor, not the whole rule. A superlative that is not
    /// spelled here is still a superlative.
    #[test]
    fn the_home_publishes_no_superlative_and_no_turnaround_promise() {
        let content = crate::locales::neon_home(&views::brand::DEFAULT_BRANDING, None);
        let text = format!(
            "{} {} {}",
            content.tagline,
            page_text(&content.bands),
            content.meta_description
        );
        let lowered = text.to_lowercase();
        for banned in [
            "most token-efficient",
            "fastest",
            "cheapest",
            "world-class",
            "cutting-edge",
            "industry-leading",
            "best-in-class",
            "premier",
            "guarantee",
            "certified",
        ] {
            assert!(
                !lowered.contains(banned),
                "the platform page must not publish {banned:?}: {text}"
            );
        }
        // A turnaround on this page would be a service commitment about work the
        // platform does not do — the retired fractional-GC page was where a
        // redline turnaround belonged, and it is gone.
        assert!(
            !lowered.contains("business day") && !lowered.contains("turnaround"),
            "the platform page promises no turnaround: {text}"
        );
    }

    // ── Cyber Injury Law: aggressive-but-compliant advocacy ─────────────
    //
    // The campaign positions the firm as the fighter — it names the
    // opponent, answers the visitor with action, and repeats its call to
    // action — while Nevada attorney-advertising rules hold: no outcome
    // guarantees, and the attorney-advertisement and lawyer-review notices
    // stay. These guards pin both sides, because the copy is the campaign.

    /// Every word the Cyber Injury Law home page puts in front of a reader,
    /// serialized whole: the search chrome, the lead, and every campaign
    /// field. Serializing beats listing fields by hand — a claim placed in a
    /// new field tomorrow is guarded by the same test.
    fn cyber_home_text() -> String {
        serde_yaml::to_string(&super::locales::home(&views::brand::CYBER_INJURY_BRANDING))
            .expect("Cyber Injury Law home copy serializes")
    }

    /// Every word the Cyber Injury Law services page puts in front of a
    /// reader.
    fn cyber_services_text() -> String {
        serde_yaml::to_string(&super::locales::legal_services(
            &views::brand::CYBER_INJURY_BRANDING,
        ))
        .expect("Cyber Injury Law services copy serializes")
    }

    /// The pages fight in plain language: they name the opponent and commit
    /// to what the firm does, in place of the retired "a lawyer can review
    /// what happened" pattern.
    #[test]
    fn cyber_injury_pages_fight_in_plain_language() {
        let home = cyber_home_text();
        let services = cyber_services_text();
        for (name, text) in [("home", &home), ("services", &services)] {
            assert!(
                text.to_lowercase().contains("insurer that lowballs you"),
                "{name} does not name the opponent it fights: {text}"
            );
        }
        assert!(
            home.to_lowercase()
                .contains("we move before evidence disappears"),
            "the home page commits to acting on evidence first: {home}"
        );
        assert!(
            home.contains("We prove who was careless and hold them to it.")
                && services.contains("We prove who was responsible and hold them to it."),
            "both pages answer negligence with what the firm does: {home} | {services}"
        );
        assert!(
            services.contains("We prove who was responsible and hold them to it."),
            "the services page answers negligence with what the firm does: {services}"
        );
        // The hero is stored as words, not a string: join its words to pin
        // the statement the way a reader meets it.
        let hero_statement = super::locales::legal_services(&views::brand::CYBER_INJURY_BRANDING)
            .hero_lines
            .iter()
            .map(|line| {
                line.iter()
                    .map(|word| word.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            hero_statement.contains("We don't back down. Neither should you."),
            "the services hero states the commitment to the fight: {hero_statement}"
        );
        assert!(
            services.contains("negotiate from strength, and file when necessary"),
            "the services page states how the firm fights: {services}"
        );
    }

    /// The hedged pattern the tone rewrite replaced stays replaced. A hedge
    /// reads as a disclaimer to a visitor who is ready to hire.
    #[test]
    fn cyber_injury_pages_do_not_hedge() {
        for (name, text) in [
            ("home", cyber_home_text()),
            ("services", cyber_services_text()),
        ] {
            let lowered = text.to_lowercase();
            for hedge in [
                "a lawyer can review",
                "we can discuss the circumstances",
                "helps determine whether a claim may fit",
            ] {
                assert!(
                    !lowered.contains(hedge),
                    "{name} hedges with {hedge:?}: {text}"
                );
            }
        }
    }

    /// Aggressive never means promising a result. The pages commit to effort
    /// and fighting — never to winning the visitor money. The banned list is
    /// a floor, not the whole rule: any outcome guarantee is a violation even
    /// when it is not spelled here.
    #[test]
    fn cyber_injury_pages_never_promise_an_outcome() {
        for (name, text) in [
            ("home", cyber_home_text()),
            ("services", cyber_services_text()),
        ] {
            let lowered = text.to_lowercase();
            for promise in [
                "we guarantee",
                "guaranteed",
                "we will win",
                "you will win",
                "we will get you money",
                "money-back",
            ] {
                assert!(
                    !lowered.contains(promise),
                    "{name} promises {promise:?}: {text}"
                );
            }
        }
    }

    /// Every required advertising notice still renders.
    #[test]
    fn cyber_injury_pages_keep_every_required_notice() {
        let home = cyber_home_text();
        let services = cyber_services_text();
        for notice in [
            "Attorney Advertising",
            "Attorney advertisement. A lawyer must review the facts before an engagement.",
            "Attorney advertisement. Submitting an inquiry does not create an attorney-client relationship. Any engagement requires a written agreement.",
        ] {
            assert!(
                home.contains(notice),
                "the home page drops a required notice ({notice:?}): {home}"
            );
        }
        assert!(
            services.contains("Attorney advertisement"),
            "the services page drops the advertising notice: {services}"
        );
        assert!(
            services.contains("A lawyer reviews the facts before any engagement"),
            "the services page drops the lawyer-review notice: {services}"
        );
        assert!(
            home.contains("$29/mo") && home.contains("$290/year prepaid"),
            "the subscription referral keeps its prices: {home}"
        );
    }

    #[allow(clippy::needless_pass_by_value)]
    fn assert_catalog(content: webapp::marketing_page::PageContent, title: &str) {
        assert_eq!(content.title, title);
        assert!(!content.meta_description.is_empty(), "{title}");
        if !content.bands.is_empty() {
            assert!(
                !page_text(&content.bands).is_empty(),
                "{title} renders no band text"
            );
        }
    }

    #[test]
    fn each_firm_page_constructor_loads_its_catalog_title() {
        let neon = &views::brand::DEFAULT_BRANDING;
        let host = None;
        assert_catalog(super::legal_aid(neon), "Legal Aid");
        assert_catalog(super::lawyers(neon), "Navigator for lawyers");
        assert_catalog(
            super::legal_services(&views::brand::GUIEB_SHOOK_BRANDING),
            "Legal Services",
        );
        assert_catalog(
            super::explainer(&views::brand::VESTA_BRANDING, "explainer-probate"),
            "Probate",
        );
        for (stem, title) in [
            ("explainer-first-steps", "Before an investigation interview"),
            ("explainer-process", "How a criminal case moves"),
            ("explainer-documents", "Reviewing a criminal record"),
        ] {
            assert_catalog(super::explainer(&views::brand::AEGIS_BRANDING, stem), title);
        }
        for (stem, title) in [
            ("explainer-first-steps", "Before buying or selling property"),
            ("explainer-process", "Reading a lease before signing"),
            ("explainer-documents", "Preparing for a property dispute"),
        ] {
            assert_catalog(
                super::explainer(&views::brand::GROUNDWORK_BRANDING, stem),
                title,
            );
        }
        for (stem, title) in [
            ("car-accidents", "Car accident lawyers"),
            ("cybercrime", "Cybercrime lawyers"),
            ("theft", "Theft claims"),
            ("data-theft", "Data theft lawyers"),
        ] {
            assert_catalog(
                super::practice_page(&views::brand::CYBER_INJURY_BRANDING, stem),
                title,
            );
        }
        assert_catalog(
            super::delete_your_debt_gateway(neon, host),
            "Debt relief with PandA Law",
        );
        assert_catalog(
            super::delete_your_data_gateway(neon, host),
            "Privacy and data removal",
        );
        assert_catalog(super::immigration_gateway(neon, host), "Immigration");
        assert_catalog(
            super::immigration_family_green_cards(neon, host),
            "Family green cards",
        );
        assert_catalog(super::immigration_citizenship(neon, host), "Citizenship");
        assert_catalog(
            super::immigration_employment_visas(neon, host),
            "Employment visas",
        );
        assert_catalog(
            super::immigration_consular_processing(neon, host),
            "Consular processing",
        );
        assert_catalog(
            super::immigration_uscis_notices(neon, host),
            "USCIS notices",
        );
        assert_catalog(
            super::immigration_humanitarian_relief(neon, host),
            "Humanitarian relief",
        );
        assert_catalog(
            super::immigration_removal_defense(neon, host),
            "Removal defense",
        );
        assert_catalog(super::immigration_free_support(neon, host), "Free support");
        assert_catalog(
            super::estate_planning_gateway(neon, host),
            "Estate planning",
        );
        assert_catalog(
            super::accidents_gateway(neon, host),
            "Accidents and injury claims",
        );
        assert_catalog(super::divorce_gateway(neon, host), "Divorce");
    }
}
