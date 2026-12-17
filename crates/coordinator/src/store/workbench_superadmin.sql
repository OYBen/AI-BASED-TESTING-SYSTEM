ALTER TABLE workbench_accounts ADD COLUMN superadministrator INTEGER NOT NULL DEFAULT 0
    CHECK(superadministrator IN (0,1) AND
          (superadministrator=0 OR (username='superadmin' AND administrator=1 AND active=1)));
CREATE UNIQUE INDEX workbench_single_superadmin ON workbench_accounts(superadministrator) WHERE superadministrator=1;

CREATE TRIGGER workbench_protect_superadmin_role BEFORE UPDATE OF superadministrator ON workbench_accounts
WHEN OLD.superadministrator=1 AND NEW.superadministrator<>1
BEGIN SELECT RAISE(ABORT,'built-in superadmin is protected'); END;
CREATE TRIGGER workbench_protect_superadmin_account BEFORE DELETE ON workbench_accounts
WHEN OLD.superadministrator=1
BEGIN SELECT RAISE(ABORT,'built-in superadmin is protected'); END;
CREATE TRIGGER workbench_protect_superadmin_principal BEFORE UPDATE OF active,kind ON workspace_principals
WHEN (NEW.active<>1 OR NEW.kind<>'person') AND EXISTS (
  SELECT 1 FROM workbench_accounts WHERE superadministrator=1 AND principal_id=OLD.id
)
BEGIN SELECT RAISE(ABORT,'built-in superadmin is protected'); END;
