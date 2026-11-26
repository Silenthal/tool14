use std::fmt::Display;

#[derive(Default, Debug, Clone)]
pub struct NameReference {
    pub name: String,
    pub id: i32,
}

impl NameReference {
    pub fn new(name: String, id: i32) -> Self {
        Self { name, id }
    }

    pub fn blank() -> Self {
        Self {
            name: String::new(),
            id: 0,
        }
    }

    pub fn name_only(name: String) -> Self {
        Self { name, id: 0 }
    }

    pub fn get_reference_prefix(&self) -> String {
        if self.id != 0 {
            format!("<!-- {}, {} -->\n", self.name, self.id)
        } else {
            String::new()
        }
    }
}

impl Display for NameReference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

impl Into<NameReference> for &str {
    fn into(self) -> NameReference {
        NameReference::name_only(self.to_string())
    }
}

impl Into<NameReference> for &String {
    fn into(self) -> NameReference {
        NameReference::name_only(self.clone())
    }
}
