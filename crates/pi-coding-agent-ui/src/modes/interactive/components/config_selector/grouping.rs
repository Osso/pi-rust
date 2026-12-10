//! Builds resource groups and subgroups from resolved paths, with scope, origin and base-directory labels.

use super::*;

fn format_base_dir(base_dir: &JsString) -> Result<JsString, pi_js_compat::node_error::NativeNodeError> {
    let home_dir = pi_js_compat::node_os::homedir()?;
    let display_path = shorten_home_path(base_dir, &home_dir)?.replace('\\', "/");
    Ok(if display_path.ends_with('/') {
        display_path
    } else {
        js_format!("{}/", display_path)
    })
}

fn get_group_label(
    metadata: &PathMetadata,
    agent_dir: &JsString,
) -> Result<JsString, pi_js_compat::node_error::NativeNodeError> {
    if metadata.origin == MetadataOrigin::Package {
        return Ok(js_format!("{} ({})", metadata.source, scope_name(metadata.scope)));
    }
    if metadata.source == "auto" {
        if let Some(base_dir) = &metadata.base_dir {
            return Ok(if metadata.scope == SourceScope::User {
                js_format!("User ({})", format_base_dir(base_dir)?)
            } else {
                js_format!("Project ({})", format_base_dir(base_dir)?)
            });
        }
        return Ok(if metadata.scope == SourceScope::User {
            js_format!("User ({})", format_base_dir(agent_dir)?)
        } else {
            js_format!("Project ({}/)", package_config().config_dir_name)
        });
    }
    Ok(if metadata.scope == SourceScope::User {
        JsString::from("User settings")
    } else {
        JsString::from("Project settings")
    })
}

fn scope_name(scope: SourceScope) -> &'static str {
    match scope {
        SourceScope::User => "user",
        SourceScope::Project => "project",
        SourceScope::Temporary => "temporary",
    }
}

fn file_name(path: &JsString) -> JsString {
    node_basename(path)
}
fn parent_name(path: &JsString) -> JsString {
    node_basename(node_dirname(path))
}

pub(super) fn build_groups(
    resolved: &ResolvedPaths,
    agent_dir: &JsString,
) -> Result<Vec<ResourceGroup>, pi_js_compat::node_error::NativeNodeError> {
    let mut groups: Vec<ResourceGroup> = Vec::new();
    let mut group_indices: Vec<(JsString, usize)> = Vec::new();

    add_to_group(
        &resolved.extensions,
        ResourceType::Extensions,
        &mut groups,
        &mut group_indices,
        agent_dir,
    )?;
    add_to_group(
        &resolved.skills,
        ResourceType::Skills,
        &mut groups,
        &mut group_indices,
        agent_dir,
    )?;
    add_to_group(
        &resolved.prompts,
        ResourceType::Prompts,
        &mut groups,
        &mut group_indices,
        agent_dir,
    )?;
    add_to_group(
        &resolved.themes,
        ResourceType::Themes,
        &mut groups,
        &mut group_indices,
        agent_dir,
    )?;

    groups.sort_by(|a, b| {
        if a.origin != b.origin {
            return if a.origin == MetadataOrigin::Package {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        if a.scope != b.scope {
            return if a.scope == SourceScope::User {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        locale_compare_utf16(a.source.units(), b.source.units())
    });

    for group in &mut groups {
        group.subgroups.sort_by_key(|subgroup| subgroup.resource_type.order());
        for subgroup in &mut group.subgroups {
            subgroup
                .items
                .sort_by(|a, b| locale_compare_utf16(a.display_name.units(), b.display_name.units()));
        }
    }
    Ok(groups)
}

fn add_to_group(
    resources: &[ResolvedResource],
    resource_type: ResourceType,
    groups: &mut Vec<ResourceGroup>,
    group_indices: &mut Vec<(JsString, usize)>,
    agent_dir: &JsString,
) -> Result<(), pi_js_compat::node_error::NativeNodeError> {
    for resource in resources {
        let group_index = find_or_insert_group(&resource.metadata, groups, group_indices, agent_dir)?;
        find_or_insert_subgroup(&mut groups[group_index], resource_type)
            .items
            .push(build_resource_item(resource, resource_type));
    }
    Ok(())
}

fn find_or_insert_group(
    metadata: &PathMetadata,
    groups: &mut Vec<ResourceGroup>,
    group_indices: &mut Vec<(JsString, usize)>,
    agent_dir: &JsString,
) -> Result<usize, pi_js_compat::node_error::NativeNodeError> {
    let group_key = js_format!(
        "{}:{}:{}:{}",
        origin_name(metadata.origin),
        scope_name(metadata.scope),
        metadata.source,
        metadata.base_dir.clone().unwrap_or_default()
    );
    if let Some((_, index)) = group_indices.iter().find(|(key, _)| *key == group_key) {
        return Ok(*index);
    }
    groups.push(ResourceGroup {
        label: get_group_label(metadata, agent_dir)?,
        scope: metadata.scope,
        origin: metadata.origin,
        source: metadata.source.clone(),
        subgroups: Vec::new(),
    });
    let index = groups.len() - 1;
    group_indices.push((group_key, index));
    Ok(index)
}

fn find_or_insert_subgroup(group: &mut ResourceGroup, resource_type: ResourceType) -> &mut ResourceSubgroup {
    let existing = group
        .subgroups
        .iter()
        .position(|subgroup| subgroup.resource_type == resource_type);
    let subgroup_index = existing.unwrap_or_else(|| {
        group.subgroups.push(ResourceSubgroup {
            resource_type,
            label: resource_type.label().into(),
            items: Vec::new(),
        });
        group.subgroups.len() - 1
    });
    &mut group.subgroups[subgroup_index]
}

fn build_resource_item(resource: &ResolvedResource, resource_type: ResourceType) -> ResourceItem {
    let name = file_name(&resource.path);
    let parent = parent_name(&resource.path);
    let display_name = if resource_type == ResourceType::Extensions && parent != "extensions" {
        js_format!("{}/{}", parent, name)
    } else if resource_type == ResourceType::Skills && name == "SKILL.md" {
        parent
    } else {
        name
    };
    ResourceItem {
        path: resource.path.clone(),
        enabled: resource.enabled,
        metadata: resource.metadata.clone(),
        resource_type,
        display_name,
    }
}

fn origin_name(origin: MetadataOrigin) -> &'static str {
    match origin {
        MetadataOrigin::Package => "package",
        MetadataOrigin::TopLevel => "top-level",
    }
}
