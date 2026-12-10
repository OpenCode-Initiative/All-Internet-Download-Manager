-- Categories are enabled one by one. They start disabled: everything goes to the default folder.
ALTER TABLE categories ADD COLUMN enabled INTEGER NOT NULL DEFAULT 0;
