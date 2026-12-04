## ADDED Requirements

### Requirement: Relation recording holds a lock no other service holds

The lock that serializes relation-graph observations SHALL be a key that no other Ratatoskr service
holds in the shared database. Recording relations SHALL NOT wait while another service holds any of
its own advisory-lock keys.

#### Scenario: Another service holds its keys
- **WHEN** another session in the same database holds every single-`bigint` advisory-lock key the
  other Ratatoskr services use, and this service records a public observation with relations
- **THEN** the relation observation completes without waiting for that session
