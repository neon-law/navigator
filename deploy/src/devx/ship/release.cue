package release

// The input contains selected manifest fields and the independently chosen pins.
// Secret bodies and arbitrary environment values never enter this package.
#Digest: =~"^.+@sha256:[0-9a-f]{64}$"
#Claim: {
	deleted: "Retain"
	scaled: "Retain"
	name: "data"
	class: string
}
#Login: {
	user: string
	password: [string, "password"]
	ca: string
}

#Release: {
	gke: bool
	expected: {
		postgres: #Digest
		forgejo: #Digest
		web: string & !=""
		operator: string & !=""
	}
	storage: {
		postgres: #Claim
		forgejo: #Claim
		if gke {
			postgres: class: "navigator-postgres-retain"
			forgejo: class: postgres.class
			reclaim: "Retain"
		}
		reclaim: string
	}
	database: {
		postgres: "navigator"
		client: postgres
		web: string
		migration: web
		admission: web
		if gke {
			web: postgres
		}
		if !gke {
			web: =~"^navigator_native_[0-9a-f]{32}$"
		}
	}
	credentials: {
		web: #Login & {
			user: "navigator_app"
			password: ["navigator-postgres-app", "password"]
			ca: password[0]
		}
		admission: web
		migration: #Login & {
			user: "navigator_owner"
			password: ["navigator-postgres-migrator", "password"]
			ca: password[0]
		}
		forgejo: {
			provision: "navigator-forgejo-database"
			config: "navigator-forgejo-config"
			ca: "navigator-forgejo-postgres-ca"
		}
	}
	images: {
		postgres: expected.postgres
		roles: expected.postgres
		forgejoDatabase: expected.postgres
		forgejo: expected.forgejo
		forgejoInit: [expected.forgejo, expected.forgejo]
		migration: expected.web
		web: expected.web
		admission: expected.operator
	}
}
