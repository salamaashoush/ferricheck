-- Custom roles without single sign-on ----------------------------------------

SET LOCAL lock_timeout = '5s';

-- Single sign-on stays with the built-in roles: whoever runs the identity
-- provider and SCIM can sign in as, and provision, any address in the
-- organization's domains. Roles made before that rule lose the action;
-- reading a role leaves it out regardless.
UPDATE org_roles SET org_actions = array_remove(org_actions, 'sso.manage')
WHERE 'sso.manage' = ANY (org_actions);
