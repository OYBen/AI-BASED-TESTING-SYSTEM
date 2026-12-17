CREATE TABLE dingtalk_workspace_credentials (
    workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id),
    client_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    credential_ref TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK (revision > 0),
    verified_at INTEGER
);

INSERT INTO dingtalk_workspace_credentials(workspace_id,client_id,display_name,credential_ref,revision,verified_at)
SELECT c.workspace_id,r.application_key,c.display_name,c.credential_ref,c.revision,
       (SELECT max(a.at) FROM workspace_authorization_audit a
        WHERE a.workspace_id=c.workspace_id AND a.action='service_integration.credential.write' AND a.outcome='allowed')
FROM dingtalk_integration_configs c JOIN dingtalk_integration_robots r ON r.id=c.robot_id
WHERE substr(c.credential_ref,1,9)='dpapi-v1:';

