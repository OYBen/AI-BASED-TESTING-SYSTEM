{        if choice == "merge"
            && d.build == "O-241"
            && manifest["case_basis"]["target_build"] == "O-241"
            && manifest["target_environment"] == "synthetic-local"
            && manifest["case_basis"]["test_scope"]
                .as_str()
                .is_some_and(|s| d.scope == format!("{s}；加测：导出权限"))
        {
            issue_export(&tx, id, &user, &d, work, req.generation, now)?;
        }
}
